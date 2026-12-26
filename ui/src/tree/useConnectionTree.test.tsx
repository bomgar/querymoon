import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { NodeRef, TreeNode } from "../backend";
import { defaultChildren, fakeTreeBackend, summary } from "../test/treeBackend";
import type { Row } from "./model";
import { revealKeys, SAVE_DELAY_MS, useConnectionTree } from "./useConnectionTree";

function row(rows: Row[], key: string): Row {
  const found = rows.find((r) => r.key === key);
  if (!found) {
    throw new Error(`no row ${key} in ${rows.map((r) => r.key).join(", ")}`);
  }
  return found;
}

describe("useConnectionTree", () => {
  it("lists connections and loads children when expanded", async () => {
    const fake = fakeTreeBackend();
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    expect(result.current.rows.map((r) => r.key)).toEqual(["c:local"]);

    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(result.current.rows.map((r) => r.key)).toContain("c:local/s:main"));
    expect(fake.calls).toEqual([{ kind: "connection", connectionId: "local" }]);

    act(() => result.current.toggle(row(result.current.rows, "c:local/s:main")));
    await waitFor(() =>
      expect(result.current.rows.map((r) => r.key)).toContain("c:local/s:main/g:table"),
    );

    act(() => result.current.collapse(row(result.current.rows, "c:local")));
    expect(result.current.rows.map((r) => r.key)).toEqual(["c:local"]);
    // Re-expanding uses the cache.
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    expect(fake.calls).toHaveLength(2);
  });

  it("ignores expand on leaves", async () => {
    const fake = fakeTreeBackend([summary("bad", { configError: "broken" })]);
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:bad")));
    expect(result.current.rows[0]?.expanded).toBe(false);
  });

  it("records failures to load children", async () => {
    const fake = fakeTreeBackend([summary("local")], () => Promise.reject("boom"));
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() =>
      expect(result.current.children.get("c:local")).toEqual({ status: "error", message: "boom" }),
    );
  });

  it("reloads connection roots and SQL folders on change events", async () => {
    let files: TreeNode[] = [];
    const fake = fakeTreeBackend([summary("local")], (ref) =>
      Promise.resolve(ref.kind === "sqlFolder" ? files : defaultChildren(ref)),
    );
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(result.current.rows).toHaveLength(3));
    act(() => result.current.expand(row(result.current.rows, "c:local/sql")));
    await waitFor(() => expect(result.current.children.get("c:local/sql")?.status).toBe("loaded"));
    expect(result.current.rows).toHaveLength(3);

    files = [{ kind: "sqlFile", connectionId: "local", name: "new.sql", path: "/new.sql" }];
    fake.setList([summary("local"), summary("other")]);
    act(() => fake.fireChanged());
    await waitFor(() =>
      expect(result.current.rows.map((r) => r.key)).toContain("c:local/sql/f:new.sql"),
    );
    expect(result.current.rows.map((r) => r.key)).toContain("c:other");
  });

  it("does not involve the user to connect when files changed", async () => {
    const fake = fakeTreeBackend();
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(result.current.rows).toHaveLength(3));
    expect([fake.calls.length, fake.reloaded]).toEqual([1, []]);
    act(() => fake.fireChanged());
    await waitFor(() => expect(result.current.rows).toHaveLength(3));
    expect([fake.calls.length, fake.reloaded]).toEqual([1, ["local"]]);
    // Collapsed meanwhile: expanding is the user's action again.
    act(() => result.current.collapse(row(result.current.rows, "c:local")));
    act(() => fake.fireChanged());
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(result.current.rows).toHaveLength(3));
    expect([fake.calls.length, fake.reloaded]).toEqual([2, ["local"]]);
  });

  it("waits for a connection that is connecting before reloading changed files", async () => {
    let connected: (nodes: TreeNode[]) => void = () => {};
    const fake = fakeTreeBackend(
      [summary("local")],
      () =>
        new Promise((resolve) => {
          connected = resolve;
        }),
    );
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    act(() => fake.fireChanged());
    expect(fake.reloaded).toEqual([]);
    await act(async () => connected([]));
    expect(fake.reloaded).toEqual(["local"]);
    await act(async () =>
      connected(defaultChildren({ kind: "connection", connectionId: "local" })),
    );
    expect(result.current.rows).toHaveLength(3);
    expect([fake.calls.length, fake.reloaded.length]).toEqual([1, 1]);
  });

  it("refreshes a connection's subtree", async () => {
    const fake = fakeTreeBackend();
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(result.current.rows).toHaveLength(3));
    act(() => result.current.refreshConnection("local"));
    await waitFor(() => expect(fake.calls).toHaveLength(2));
    await waitFor(() => expect(result.current.rows).toHaveLength(3));
  });

  it("disconnect collapses the connection and drops its cache", async () => {
    const fake = fakeTreeBackend();
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(result.current.rows).toHaveLength(3));
    act(() => result.current.disconnect("local"));
    await waitFor(() => expect(result.current.rows).toHaveLength(1));
    expect(fake.disconnected).toEqual(["local"]);
    expect(result.current.children.has("c:local")).toBe(false);
  });

  it("ignores children that arrive after a refresh", async () => {
    const pending: ((nodes: TreeNode[]) => void)[] = [];
    const fake = fakeTreeBackend([summary("local")], () => new Promise((r) => pending.push(r)));
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(pending).toHaveLength(1));
    act(() => result.current.refreshConnection("local"));
    await waitFor(() => expect(pending).toHaveLength(2));
    await act(async () => pending[0]?.([{ kind: "message", text: "stale", error: false }]));
    expect(result.current.children.get("c:local")).toEqual({ status: "loading" });
    await act(async () => pending[1]?.([{ kind: "message", text: "fresh", error: false }]));
    expect(result.current.rows.map((r) => r.label)).toContain("fresh");
    expect(result.current.rows.map((r) => r.label)).not.toContain("stale");
  });

  it("reports a failing connection list", async () => {
    const fake = fakeTreeBackend();
    fake.backend.list = () => Promise.reject("no dir");
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.listError).toBe("no dir"));
  });

  it("unsubscribes from change events on unmount", async () => {
    const fake = fakeTreeBackend();
    const { result, unmount } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    unmount();
    fake.fireChanged();
  });

  it("reveals a relation: expands its parents and selects it", async () => {
    const fake = fakeTreeBackend();
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() =>
      fake.fireReveal({
        connectionId: "local",
        database: null,
        schema: "main",
        relation: "users",
        kind: "table",
      }),
    );
    const key = "c:local/s:main/g:table/r:users";
    await waitFor(() => expect(result.current.rows.map((r) => r.key)).toContain(key));
    expect(result.current.selected).toBe(key);
    expect(result.current.revealing).toBe(key);
    // The relation itself stays collapsed: its folders are not loaded.
    expect(row(result.current.rows, key).expanded).toBe(false);
    expect(fake.calls.map((c) => c.kind)).not.toContain("relation");
    act(() => result.current.revealDone());
    expect(result.current.revealing).toBeNull();
    expect(
      revealKeys({ connectionId: "c", database: null, schema: "s", relation: "v", kind: "view" }),
    ).toEqual({
      open: ["c:c", "c:c/s:s", "c:c/s:s/g:view"],
      relation: "c:c/s:s/g:view/r:v",
    });
    // PostgreSQL: the schemas are under the active database.
    expect(
      revealKeys({ connectionId: "c", database: "d", schema: "s", relation: "v", kind: "view" }),
    ).toEqual({
      open: ["c:c", "c:c/db:d", "c:c/db:d/s:s", "c:c/db:d/s:s/g:view"],
      relation: "c:c/db:d/s:s/g:view/r:v",
    });
  });

  it("switches databases: drops what was open under the connection, opens the new one", async () => {
    const children = (ref: NodeRef): Promise<TreeNode[]> =>
      Promise.resolve(
        ref.kind === "connection"
          ? [
              { kind: "database", connectionId: "pg", name: "app", active: true },
              { kind: "database", connectionId: "pg", name: "other", active: false },
            ]
          : defaultChildren(ref),
      );
    const fake = fakeTreeBackend([summary("pg", { engine: "postgres" })], children);
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:pg")));
    await waitFor(() => expect(result.current.rows.map((r) => r.key)).toContain("c:pg/db:app"));
    // Only the active database expands.
    expect(row(result.current.rows, "c:pg/db:other").ref).toBeNull();
    act(() => result.current.expand(row(result.current.rows, "c:pg/db:app")));
    await waitFor(() =>
      expect(result.current.rows.map((r) => r.key)).toContain("c:pg/db:app/s:public"),
    );
    const loads = fake.calls.length;
    await act(() => result.current.switchDatabase("pg", "other"));
    expect(fake.switched).toEqual(["pg other"]);
    // The connection reloads; the new database is expanded and selected.
    await waitFor(() => expect(fake.calls.length).toBeGreaterThan(loads));
    expect(fake.calls[loads]).toEqual({ kind: "connection", connectionId: "pg" });
    expect(result.current.selected).toBe("c:pg/db:other");
    await waitFor(() =>
      expect(result.current.rows.map((r) => r.key)).not.toContain("c:pg/db:app/s:public"),
    );
    // A failed switch changes nothing and reports the error.
    fake.failSwitch("no such database");
    await expect(result.current.switchDatabase("pg", "gone")).rejects.toBe("no such database");
  });

  it("refreshes the catalog with the tree", async () => {
    const fake = fakeTreeBackend();
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(fake.calls).toHaveLength(1));
    act(() => result.current.refreshConnection("local"));
    await waitFor(() => expect(fake.calls).toHaveLength(2));
    expect(fake.refreshed).toEqual(["local"]);
  });
});

describe("remembered tree state", () => {
  const connected = { status: { state: "connected" } } as const;
  const remembered = Promise.resolve({
    expanded: ["c:local", "c:local/s:main", "c:local/s:gone", "c:deleted"],
    selected: "c:local/s:main/g:table",
  });

  it("restores a connection's nodes only once it is connected", async () => {
    const fake = fakeTreeBackend([summary("local")], undefined, undefined, remembered);
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    // Startup never connects.
    expect(result.current.rows.map((r) => r.key)).toEqual(["c:local"]);
    expect(fake.calls).toEqual([]);

    fake.setList([summary("local", connected)]);
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() =>
      expect(result.current.rows.map((r) => r.key)).toContain("c:local/s:main/g:table"),
    );
    expect(result.current.selected).toBe("c:local/s:main/g:table");
    expect(result.current.revealing).toBe("c:local/s:main/g:table");
    // A schema that is gone and a deleted connection are forgotten.
    await waitFor(() => expect(fake.saved.length).toBeGreaterThan(0));
    await waitFor(() =>
      expect(fake.saved.at(-1)).toEqual({
        expanded: ["c:local", "c:local/s:main"],
        selected: "c:local/s:main/g:table",
      }),
    );
  });

  it("keeps waiting state when saving and lets a new selection win", async () => {
    const fake = fakeTreeBackend([summary("local")], undefined, undefined, remembered);
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.select("c:local"));
    await waitFor(() =>
      expect(fake.saved.at(-1)).toEqual({
        expanded: ["c:local", "c:local/s:gone", "c:local/s:main"],
        selected: "c:local",
      }),
    );
    fake.setList([summary("local", connected)]);
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(result.current.rows.map((r) => r.key)).toContain("c:local/s:main"));
    expect(result.current.selected).toBe("c:local");
  });

  it("does not write unchanged state, and saves what waits when it goes away", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const fake = fakeTreeBackend(
        [summary("local")],
        undefined,
        undefined,
        Promise.resolve({ expanded: ["c:local"], selected: null }),
      );
      const { result, unmount } = renderHook(() => useConnectionTree(fake.backend));
      await waitFor(() => expect(result.current.loaded).toBe(true));
      await act(() => vi.advanceTimersByTimeAsync(SAVE_DELAY_MS * 2));
      expect(fake.saved).toEqual([]);
      act(() => result.current.select("c:local"));
      unmount();
      expect(fake.saved).toEqual([{ expanded: ["c:local"], selected: "c:local" }]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps what is expanded when connecting fails", async () => {
    let fail = false;
    const fake = fakeTreeBackend([summary("local", connected)], (ref) =>
      Promise.resolve(
        fail && ref.kind === "connection"
          ? [
              { kind: "sqlFolder", connectionId: "local", count: 0 },
              { kind: "message", text: "refused", error: true },
            ]
          : defaultChildren(ref),
      ),
    );
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.expand(row(result.current.rows, "c:local")));
    await waitFor(() => expect(result.current.rows.map((r) => r.key)).toContain("c:local/s:main"));
    act(() => result.current.expand(row(result.current.rows, "c:local/s:main")));
    act(() => result.current.select("c:local/s:main"));
    await waitFor(() =>
      expect(result.current.rows.map((r) => r.key)).toContain("c:local/s:main/g:table"),
    );
    fail = true;
    act(() => result.current.refreshConnection("local"));
    await waitFor(() => expect(result.current.rows.map((r) => r.key)).toContain("c:local/m:1"));
    expect(result.current.selected).toBe("c:local/s:main");
    await waitFor(() => expect(fake.saved.at(-1)?.expanded).toEqual(["c:local", "c:local/s:main"]));
  });

  it("does not restore a selection below a node that is gone, nor wait for a hidden one", async () => {
    const gone = fakeTreeBackend(
      [summary("local")],
      undefined,
      undefined,
      Promise.resolve({ expanded: ["c:local"], selected: "c:local/s:gone" }),
    );
    const first = renderHook(() => useConnectionTree(gone.backend));
    await waitFor(() => expect(first.result.current.loaded).toBe(true));
    // Expanding connects: its children load before the tree sees it connected.
    gone.setList([summary("local", connected)]);
    act(() => first.result.current.expand(row(first.result.current.rows, "c:local")));
    await waitFor(() =>
      expect(gone.saved.at(-1)).toEqual({ expanded: ["c:local"], selected: null }),
    );
    expect(first.result.current.selected).toBeNull();

    const hidden = fakeTreeBackend(
      [summary("local", connected)],
      undefined,
      undefined,
      Promise.resolve({ expanded: ["c:local"], selected: "c:local/s:main/g:table" }),
    );
    const second = renderHook(() => useConnectionTree(hidden.backend));
    await waitFor(() => expect(second.result.current.selected).toBe("c:local/s:main/g:table"));
    // Its schema stays collapsed: nothing waits to be revealed.
    await waitFor(() => expect(second.result.current.revealing).toBeNull());
  });

  it("starts empty when the state cannot be read", async () => {
    const fake = fakeTreeBackend([summary("local")], undefined, undefined, Promise.reject("io"));
    const { result } = renderHook(() => useConnectionTree(fake.backend));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    act(() => result.current.select("c:local"));
    await waitFor(() => expect(fake.saved).toEqual([{ expanded: [], selected: "c:local" }]));
  });
});

import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useLayoutEffect } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CatalogOutline, ConnectionSummary, NodeRef, TreeNode } from "../backend";
import { defaultChildren, fakeTreeBackend, summary } from "../test/treeBackend";
import { ConnectionTree } from "./ConnectionTree";
import styles from "./ConnectionTree.module.css";
import { searchStatus } from "./TreeSearchBox";
import { type TreeBackend, useConnectionTree } from "./useConnectionTree";
import { type TreeSearchState, useTreeSearch } from "./useTreeSearch";

function Harness({ backend }: { backend: TreeBackend }) {
  const tree = useConnectionTree(backend);
  const search = useTreeSearch(tree, backend);
  return (
    <ConnectionTree
      tree={tree}
      search={search}
      actions={{
        onNew: vi.fn(),
        onEdit: vi.fn(),
        onDelete: vi.fn(),
        onOpenFile: vi.fn(),
        onSetDefaultSchema: vi.fn(),
        onNewFile: vi.fn(),
        onRenameFile: vi.fn(),
        onDuplicateFile: vi.fn(),
        onDeleteFile: vi.fn(),
        onShowDdl: vi.fn(),
        onCopyDdl: vi.fn(),
        onNewDdlFile: vi.fn(),
        onAppendDdl: vi.fn(),
        sqlFiles: vi.fn(() => Promise.resolve([])),
        onCopyFile: vi.fn(),
        onPasteFiles: vi.fn(),
        onCopyName: vi.fn(),
      }}
    />
  );
}

const connected = { status: { state: "connected" } } as const;

/** `main` with the table `users` (as the fake tree backend shows it). */
const outline: CatalogOutline = {
  database: null,
  schemas: [{ name: "main", relations: [{ name: "users", kind: "table" }] }],
};

function setup(
  connections: ConnectionSummary[] = [summary("local", connected), summary("other")],
  children?: (ref: NodeRef) => Promise<TreeNode[]>,
  outlineOf: (id: string) => Promise<CatalogOutline | null> = () => Promise.resolve(outline),
) {
  const fake = fakeTreeBackend(connections, children, outlineOf);
  render(<Harness backend={fake.backend} />);
  return fake;
}

function selected(): string | undefined {
  return screen
    .getAllByRole("treeitem")
    .find((el) => el.getAttribute("aria-selected") === "true")
    ?.querySelector(`.${styles.label}`)?.textContent;
}

function box(): HTMLElement {
  return screen.getByRole("searchbox", { name: "Search connections" });
}

function type(text: string) {
  fireEvent.change(box(), { target: { value: text } });
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("tree search", () => {
  it("centers a search match outside the rendered window", async () => {
    setup(Array.from({ length: 1000 }, (_, i) => summary(i === 500 ? "target" : `db${i}`)));
    const tree = await screen.findByRole("tree");
    Object.defineProperty(tree, "scrollHeight", { value: 22000 });
    expect(screen.queryByText("target")).toBeNull();
    type("target");
    await waitFor(() => expect(tree.scrollTop).toBe(500 * 22 + 11 - 200));
    fireEvent.scroll(tree);
    expect(selected()).toBe("target");
    expect(screen.getByText("db501")).toBeInTheDocument();
  });

  it("jumps to a table in a schema not expanded yet and marks the match", async () => {
    const fake = setup();
    await waitFor(() => expect(screen.getAllByRole("treeitem")).toHaveLength(2));
    type("usr");
    await waitFor(() => expect(selected()).toBe("users"));
    // Only the connected connection's files and catalog are searched.
    expect(fake.outlined).toEqual(["local"]);
    expect(fake.calls).toContainEqual({ kind: "sqlFolder", connectionId: "local" });
    expect(fake.calls).not.toContainEqual({ kind: "sqlFolder", connectionId: "other" });
    expect(screen.getByRole("status")).toHaveTextContent("1 / 1 · 1 not connected");
    const marks = document.querySelectorAll('[role="treeitem"][aria-selected="true"] mark');
    expect([...marks].map((m) => m.textContent)).toEqual(["us", "r"]);
  });

  it("goes through matches with Enter, F3 and Shift", async () => {
    setup([summary("orders", connected), summary("dorm")]);
    await waitFor(() => expect(screen.getAllByRole("treeitem")).toHaveLength(2));
    // Connection names match before anything else is loaded.
    type("or");
    await waitFor(() => expect(selected()).toBe("orders"));
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("1 / 3"));
    // report.sql, then dorm.
    fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => expect(selected()).toBe("report.sql"));
    fireEvent.keyDown(box(), { key: "F3" });
    expect(selected()).toBe("dorm");
    fireEvent.keyDown(box(), { key: "Enter" });
    expect(selected()).toBe("orders");
    fireEvent.keyDown(box(), { key: "Enter", shiftKey: true });
    expect(selected()).toBe("dorm");
    fireEvent.keyDown(box(), { key: "F3", shiftKey: true });
    await waitFor(() => expect(selected()).toBe("report.sql"));
    // Other keys type as usual.
    fireEvent.keyDown(box(), { key: "x" });
  });

  it("wraps in both directions with Ctrl+N and Ctrl+P without leaving search", async () => {
    setup([summary("db1"), summary("db2"), summary("db3")]);
    const input = await screen.findByRole("searchbox");
    input.focus();
    type("db");
    await settle();
    expect(selected()).toBe("db1");
    const press = (key: string) => fireEvent.keyDown(input, { key, ctrlKey: true });
    expect(press("p")).toBe(false);
    expect(selected()).toBe("db3");
    expect(press("n")).toBe(false);
    expect(selected()).toBe("db1");
    press("n");
    expect(selected()).toBe("db2");
    expect(input).toHaveFocus();
    expect(input).toHaveValue("db");
    for (const modifiers of [
      {},
      { metaKey: true },
      { ctrlKey: true, altKey: true },
      { ctrlKey: true, shiftKey: true },
    ]) {
      expect(fireEvent.keyDown(input, { key: "p", ...modifiers })).toBe(true);
    }
    expect(selected()).toBe("db2");
  });

  it("says when nothing matches", async () => {
    setup();
    await waitFor(() => expect(screen.getAllByRole("treeitem")).toHaveLength(2));
    type("zzz");
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("no matches"));
    expect(selected()).toBeUndefined();
  });

  it("searches names when files or the catalog cannot be loaded", async () => {
    setup(
      [summary("local", connected)],
      (ref) =>
        ref.kind === "sqlFolder"
          ? Promise.reject("unreadable")
          : Promise.resolve(defaultChildren(ref)),
      () => Promise.reject("down"),
    );
    await waitFor(() => expect(screen.getAllByRole("treeitem")).toHaveLength(1));
    type("loc");
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("1 / 1"));
    expect(screen.getByRole("status")).not.toHaveTextContent("not connected");
  });

  it("is focused with / and Ctrl+F; Escape clears it and ArrowDown returns to the tree", async () => {
    setup();
    await waitFor(() => expect(screen.getAllByRole("treeitem")).toHaveLength(2));
    const tree = screen.getByRole("tree");
    tree.focus();
    fireEvent.keyDown(tree, { key: "/" });
    expect(box()).toHaveFocus();
    fireEvent.keyDown(box(), { key: "ArrowDown" });
    expect(tree).toHaveFocus();
    fireEvent.keyDown(tree, { key: "f", ctrlKey: true });
    expect(box()).toHaveFocus();
    type("oth");
    await waitFor(() => expect(selected()).toBe("other"));
    fireEvent.keyDown(box(), { key: "Escape" });
    expect(box()).toHaveValue("");
    expect(tree).toHaveFocus();
    expect(screen.queryByRole("status")).toBeNull();
    // The selection stays where the search left it.
    expect(selected()).toBe("other");
    // Other Ctrl / Alt combinations are left alone.
    fireEvent.keyDown(tree, { key: "a", ctrlKey: true });
    fireEvent.keyDown(tree, { key: "a", altKey: true });
    expect(selected()).toBe("other");
  });
});

it("reserves letters for commands and jumps among visible rows", async () => {
  setup([summary("alpha"), summary("beta"), summary("gamma")]);
  await waitFor(() => expect(screen.getAllByRole("treeitem")).toHaveLength(3));
  const tree = screen.getByRole("tree");
  const press = (key: string, ctrlKey = false) => fireEvent.keyDown(tree, { key, ctrlKey });
  Object.defineProperty(tree, "clientHeight", { value: 88 });
  tree.focus();
  press("j");
  press("b");
  expect(selected()).toBe("alpha");
  press("d", true);
  expect(selected()).toBe("gamma");
  press("u", true);
  expect(selected()).toBe("alpha");
  press("G");
  press("k");
  expect(selected()).toBe("beta");
  press("g");
  box().focus();
  tree.focus();
  press("g");
  expect(selected()).toBe("beta");
  press("g");
  expect(selected()).toBe("alpha");
});

describe("searchStatus", () => {
  const base = {
    query: "x",
    matches: [],
    current: null,
    loading: false,
    notSearched: 0,
  } as unknown as TreeSearchState;

  it("describes the search state", () => {
    expect(searchStatus({ ...base, query: " " })).toBe("");
    expect(searchStatus({ ...base, loading: true })).toBe("searching…");
    expect(searchStatus(base)).toBe("no matches");
    const two = { ...base, matches: [{}, {}] } as unknown as TreeSearchState;
    expect(searchStatus(two)).toBe("– / 2");
    expect(searchStatus({ ...two, current: 2, notSearched: 3 })).toBe("2 / 2 · 3 not connected");
  });
});

/** Lets pending loads and effects finish. */
async function settle() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
}

/** Types `query` as soon as the connections are there; shows the selected key. */
function TypesOnLoad({ backend, query }: { backend: TreeBackend; query: string }) {
  const tree = useConnectionTree(backend);
  const { setQuery } = useTreeSearch(tree, backend);
  const { connections } = tree;
  useLayoutEffect(() => {
    if (connections.length > 0) {
      setQuery(query);
    }
  }, [connections, setQuery, query]);
  return <output>{tree.selected ?? "none"}</output>;
}

describe("useTreeSearch", () => {
  it("reloads what it searches when connections change, without jumping", async () => {
    const fake = setup([summary("local")]);
    await waitFor(() => expect(screen.getAllByRole("treeitem")).toHaveLength(1));
    type("users");
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("no matches"));
    expect(fake.outlined).toEqual([]);
    fake.setList([summary("local", connected)]);
    act(() => fake.fireChanged());
    await waitFor(() => expect(fake.outlined).toEqual(["local"]));
    await settle();
    // Found, but not jumped to.
    expect(screen.getByRole("status")).toHaveTextContent("– / 1");
    fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => expect(selected()).toBe("users"));
    expect(screen.getByRole("status")).toHaveTextContent("1 / 1");
  });

  it("leaves a row selected in the tree alone when the connection list reloads", async () => {
    const fake = setup([summary("local", connected), summary("other")]);
    await waitFor(() => expect(screen.getAllByRole("treeitem")).toHaveLength(2));
    type("users");
    await waitFor(() => expect(selected()).toBe("users"));
    await settle();
    // The user goes on in the tree and picks another row, keeping the query.
    fireEvent.click(screen.getByText("other"));
    // A reload brings a new list (as the backend does).
    fake.setList([summary("local", connected), summary("other")]);
    act(() => fake.fireChanged());
    await waitFor(() => expect(fake.outlined).toEqual(["local", "local"]));
    await settle();
    expect(selected()).toBe("other");
  });

  it("jumps after typing even while effects of an earlier render are pending", async () => {
    // Typing right after the connection list arrived, before that render's
    // effects ran (#177): React flushes them before rendering the new query.
    // A layout effect's update reproduces that order deterministically.
    const fake = fakeTreeBackend([summary("orders", connected), summary("dorm")]);
    render(<TypesOnLoad backend={fake.backend} query="or" />);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("c:orders"));
  });

  it("does not find what was loaded for a connection that is no longer connected", async () => {
    // `slow` loads once; reloading it never finishes, so the loaded data stays.
    let loads = 0;
    const fake = setup(
      [summary("local", connected), summary("slow", connected)],
      undefined,
      (id) => {
        if (id === "slow" && ++loads > 1) {
          return new Promise(() => {});
        }
        return Promise.resolve(id === "local" ? outline : null);
      },
    );
    await waitFor(() => expect(screen.getAllByRole("treeitem")).toHaveLength(2));
    type("users");
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("1 / 1"));
    // Disconnected elsewhere: the list says so before anything reloads.
    fake.setList([summary("local"), summary("slow", connected)]);
    act(() => fake.fireChanged());
    await settle();
    expect(screen.getByRole("status")).toHaveTextContent("no matches · 1 not connected");
  });
});

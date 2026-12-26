import { describe, expect, it } from "vitest";
import type { TreeNode } from "../backend";
import { summary } from "../test/treeBackend";
import { type ChildState, flatten } from "./model";
import {
  connectionOf,
  keepConnections,
  pendingFrom,
  settled,
  stillThere,
  takePending,
  toSave,
  withoutGone,
  withoutGoneLoaded,
} from "./remembered";

const schema = (name: string): TreeNode => ({
  kind: "schema",
  connectionId: "pg",
  name,
  isDefault: false,
});

describe("remembered tree state", () => {
  it("finds the connection of a key", () => {
    expect(connectionOf("c:pg")).toBe("pg");
    expect(connectionOf("c:pg/s:public")).toBe("pg");
    expect(connectionOf("x:pg")).toBeNull();
  });

  it("groups remembered keys by connection and takes them out per connection", () => {
    const pending = pendingFrom({
      expanded: ["c:pg", "c:pg/s:a", "c:lite", "junk"],
      selected: "c:pg/s:a",
    });
    expect([...pending.expanded]).toEqual([
      ["pg", ["c:pg", "c:pg/s:a"]],
      ["lite", ["c:lite"]],
    ]);
    expect(pending.selected).toBe("c:pg/s:a");
    expect(pendingFrom({ expanded: [], selected: "junk" }).selected).toBeNull();

    const lite = takePending(pending, "lite");
    expect(lite.expanded).toEqual(["c:lite"]);
    expect(lite.selected).toBeNull();
    expect(lite.pending.selected).toBe("c:pg/s:a");
    const pg = takePending(lite.pending, "pg");
    expect(pg.expanded).toEqual(["c:pg", "c:pg/s:a"]);
    expect(pg.selected).toBe("c:pg/s:a");
    expect(pg.pending).toEqual({ expanded: new Map(), selected: null });
    // Nothing left: the same object.
    expect(takePending(pg.pending, "pg").pending).toBe(pg.pending);
  });

  it("forgets connections that no longer exist", () => {
    const pending = pendingFrom({ expanded: ["c:pg", "c:old"], selected: "c:old/s:x" });
    const kept = keepConnections(pending, ["pg"]);
    expect([...kept.expanded.keys()]).toEqual(["pg"]);
    expect(kept.selected).toBeNull();
    expect(keepConnections(kept, ["pg"])).toBe(kept);
  });

  it("drops keys below a node that has no such child any more", () => {
    const nodes = [schema("a")];
    expect(stillThere("c:pg", "c:pg", nodes)).toBe(true);
    expect(stillThere("c:other/s:b", "c:pg", nodes)).toBe(true);
    expect(stillThere("c:pg/s:a/g:table", "c:pg", nodes)).toBe(true);
    expect(stillThere("c:pg/s:b", "c:pg", nodes)).toBe(false);
    const keys = new Set(["c:pg", "c:pg/s:a", "c:pg/s:b", "c:pg/s:b/g:table"]);
    expect([...withoutGone(keys, "c:pg", nodes)]).toEqual(["c:pg", "c:pg/s:a"]);
    const unchanged = new Set(["c:pg", "c:pg/s:a"]);
    expect(withoutGone(unchanged, "c:pg", nodes)).toBe(unchanged);
  });

  it("drops nothing below children that are incomplete (an error, not connected)", () => {
    const failed: TreeNode[] = [
      { kind: "sqlFolder", connectionId: "pg", count: 0 },
      { kind: "message", text: "connection refused", error: true },
    ];
    expect(stillThere("c:pg/s:a", "c:pg", failed)).toBe(true);
    const waiting: TreeNode[] = [
      { kind: "sqlFolder", connectionId: "pg", count: 0 },
      { kind: "message", text: "not connected", error: false, incomplete: true },
    ];
    expect(stillThere("c:pg/s:a", "c:pg", waiting)).toBe(true);
    const empty: TreeNode[] = [{ kind: "message", text: "no schemas", error: false }];
    expect(stillThere("c:pg/s:a", "c:pg", empty)).toBe(false);
  });

  it("is settled once every expanded visible row has its children", () => {
    const rows = flatten(
      [summary("pg")],
      new Set(["c:pg", "c:pg/s:a"]),
      new Map([["c:pg", { status: "loaded", nodes: [schema("a")] }]]),
    );
    expect(settled(rows, new Map([["c:pg", { status: "loaded", nodes: [schema("a")] }]]))).toBe(
      false,
    );
    expect(
      settled(
        rows,
        new Map<string, ChildState>([
          ["c:pg", { status: "loaded", nodes: [schema("a")] }],
          ["c:pg/s:a", { status: "error", message: "no" }],
        ]),
      ),
    ).toBe(true);
    expect(settled(rows, new Map<string, ChildState>([["c:pg", { status: "loading" }]]))).toBe(
      false,
    );
  });

  it("checks against every loaded node, not loading or failed ones", () => {
    const keys = new Set(["c:pg/s:a", "c:pg/s:b", "c:x/s:y"]);
    const kept = withoutGoneLoaded(
      keys,
      new Map([
        ["c:pg", { status: "loaded", nodes: [schema("a")] }],
        ["c:x", { status: "error", message: "no" }],
      ] as const),
    );
    expect([...kept]).toEqual(["c:pg/s:a", "c:x/s:y"]);
  });

  it("saves what is expanded plus what still waits, sorted", () => {
    const pending = pendingFrom({ expanded: ["c:b"], selected: "c:b" });
    expect(toSave(new Set(["c:c", "c:a"]), null, pending)).toEqual({
      expanded: ["c:a", "c:b", "c:c"],
      selected: "c:b",
    });
    expect(toSave(new Set(), "c:a", pending).selected).toBe("c:a");
  });
});

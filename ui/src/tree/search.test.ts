import { describe, expect, it } from "vitest";
import type { CatalogOutline } from "../backend";
import { summary } from "../test/treeBackend";
import { flatten, type Row } from "./model";
import {
  type ConnectedSource,
  findMatches,
  fuzzyMatch,
  matchedRows,
  type SearchEntry,
  searchEntries,
  stepMatch,
  typeAhead,
  typeAheadTarget,
} from "./search";

const shop: CatalogOutline = {
  database: null,
  schemas: [
    {
      name: "main",
      relations: [
        { name: "orders", kind: "table" },
        { name: "order_items", kind: "table" },
        { name: "open_orders", kind: "view" },
      ],
    },
  ],
};

function entry(key: string, label: string): SearchEntry {
  return { key, open: [], label };
}

describe("searchEntries", () => {
  it("lists connections, and files and catalog objects of connected ones, in tree order", () => {
    const connected = new Map<string, ConnectedSource>([
      ["db", { files: ["report.sql"], outline: shop }],
    ]);
    const entries = searchEntries([summary("db"), summary("other")], connected);
    expect(entries).toEqual([
      { key: "c:db", open: [], label: "db" },
      { key: "c:db/sql/f:report.sql", open: ["c:db", "c:db/sql"], label: "report.sql" },
      { key: "c:db/s:main", open: ["c:db"], label: "main" },
      {
        key: "c:db/s:main/g:table/r:orders",
        open: ["c:db", "c:db/s:main", "c:db/s:main/g:table"],
        label: "orders",
      },
      {
        key: "c:db/s:main/g:table/r:order_items",
        open: ["c:db", "c:db/s:main", "c:db/s:main/g:table"],
        label: "order_items",
      },
      {
        key: "c:db/s:main/g:view/r:open_orders",
        open: ["c:db", "c:db/s:main", "c:db/s:main/g:view"],
        label: "open_orders",
      },
      { key: "c:other", open: [], label: "other" },
    ]);
  });

  it("puts schemas under the active database and skips a missing outline", () => {
    const connected = new Map<string, ConnectedSource>([
      [
        "pg",
        {
          files: [],
          outline: { database: "app", schemas: [{ name: "public", relations: [] }] },
        },
      ],
      ["broken", { files: ["a.sql"], outline: null }],
    ]);
    const entries = searchEntries([summary("pg"), summary("broken")], connected);
    expect(entries.map((e) => [e.key, e.open])).toEqual([
      ["c:pg", []],
      ["c:pg/db:app/s:public", ["c:pg", "c:pg/db:app"]],
      ["c:broken", []],
      ["c:broken/sql/f:a.sql", ["c:broken", "c:broken/sql"]],
    ]);
  });
});

describe("fuzzyMatch", () => {
  it("prefers a contiguous match, case-insensitively", () => {
    expect(fuzzyMatch("ORD", "big_orders")).toEqual([4, 5, 6]);
  });

  it("matches characters in order", () => {
    expect(fuzzyMatch("ordit", "order_items")).toEqual([0, 1, 2, 6, 7]);
    expect(fuzzyMatch("tio", "order_items")).toBeNull();
    expect(fuzzyMatch("", "order_items")).toBeNull();
  });
});

describe("findMatches", () => {
  it("keeps tree order and positions; a blank query matches nothing", () => {
    const entries = [entry("a", "orders"), entry("b", "users"), entry("c", "open_orders")];
    expect(findMatches(entries, "ord").map((m) => [m.index, m.positions])).toEqual([
      [0, [0, 1, 2]],
      [2, [5, 6, 7]],
    ]);
    expect(findMatches(entries, "  ")).toEqual([]);
  });
});

describe("stepMatch", () => {
  const entries = [
    entry("c:a", "a"),
    entry("c:a/s:x", "x1"),
    entry("c:a/s:x/g:table/r:t", "t"),
    entry("c:a/s:y", "x2"),
    entry("c:b", "x3"),
  ];
  const matches = findMatches(entries, "x");
  const go = (selected: string | null, direction: "here" | "next" | "previous") =>
    stepMatch(matches, entries, selected, direction)?.entry.key;

  it("stays on a selected match while typing, else moves on", () => {
    expect(go("c:a/s:y", "here")).toBe("c:a/s:y");
    expect(go("c:a", "here")).toBe("c:a/s:x");
    expect(go(null, "here")).toBe("c:a/s:x");
    expect(go("elsewhere", "here")).toBe("c:a/s:x");
  });

  it("goes to the next and previous match, wrapping around", () => {
    expect(go("c:a/s:x", "next")).toBe("c:a/s:y");
    expect(go("c:b", "next")).toBe("c:a/s:x");
    expect(go("c:a/s:y", "previous")).toBe("c:a/s:x");
    expect(go("c:a/s:x", "previous")).toBe("c:b");
    expect(go(null, "previous")).toBe("c:b");
  });

  it("places rows inside an entry after it", () => {
    const column = "c:a/s:x/g:table/r:t/d:columns/col:id";
    expect(go(column, "here")).toBe("c:a/s:y");
    expect(go(column, "next")).toBe("c:a/s:y");
    // The schema the row is in comes before it.
    expect(go("c:a/s:x/g:table", "previous")).toBe("c:a/s:x");
  });

  it("finds nothing without matches", () => {
    expect(stepMatch([], entries, "c:a", "next")).toBeNull();
  });
});

describe("matchedRows", () => {
  it("maps visible matching rows to their positions", () => {
    const rows = flatten([summary("orders"), summary("users")], new Set(), new Map());
    const matches = findMatches([entry("c:orders", "orders"), entry("c:gone", "ord")], "ord");
    expect([...matchedRows(rows, matches)]).toEqual([["c:orders", [0, 1, 2]]]);
    expect(matchedRows(rows, []).size).toBe(0);
  });
});

describe("type-ahead", () => {
  const rows: Row[] = flatten(
    ["alpha", "beta", "bravo", "charlie"].map((id) => summary(id)),
    new Set(),
    new Map(),
  );

  it("finds the next row starting with the prefix, wrapping", () => {
    expect(typeAheadTarget(rows, 0, "B", false)).toBe(1);
    expect(typeAheadTarget(rows, 1, "b", false)).toBe(2);
    expect(typeAheadTarget(rows, 2, "b", false)).toBe(1);
    expect(typeAheadTarget(rows, 1, "b", true)).toBe(1);
    expect(typeAheadTarget(rows, -1, "a", false)).toBe(0);
    expect(typeAheadTarget(rows, 0, "z", false)).toBeNull();
    expect(typeAheadTarget([], 0, "a", false)).toBeNull();
    expect(typeAheadTarget(rows, 0, "", false)).toBeNull();
  });

  it("narrows with more characters and cycles with a repeated one", () => {
    expect(typeAhead(rows, 0, "b")).toBe(1);
    expect(typeAhead(rows, 1, "br")).toBe(2);
    expect(typeAhead(rows, 1, "be")).toBe(1);
    expect(typeAhead(rows, 1, "bb")).toBe(2);
    expect(typeAhead(rows, 1, "bx")).toBeNull();
  });
});

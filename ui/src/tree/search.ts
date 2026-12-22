import type { CatalogOutline, ConnectionSummary, TreeNode } from "../backend";
import { childKey, connectionKey, isWithin, type Row } from "./model";

/** Something the search can find, and how to show it in the tree. */
export type SearchEntry = {
  /** Key of the row that shows it. */
  key: string;
  /** Rows to expand (outermost first) so that the row is visible. */
  open: string[];
  label: string;
};

/** What a connected connection adds to the search. */
export type ConnectedSource = {
  /** Names of its SQL files. */
  files: string[];
  /** Its schemas, tables and views; null when the catalog could not be loaded. */
  outline: CatalogOutline | null;
};

/**
 * Everything searchable, in tree order: every connection's name and, for the
 * connected ones (those in `connected`), their SQL files, schemas, tables and
 * views. Keys are built like the tree builds them, so a match can be revealed.
 */
export function searchEntries(
  connections: ConnectionSummary[],
  connected: ReadonlyMap<string, ConnectedSource>,
): SearchEntry[] {
  const entries: SearchEntry[] = [];
  for (const connection of connections) {
    const connectionId = connection.id;
    const root = connectionKey(connectionId);
    entries.push({ key: root, open: [], label: connection.label });
    const source = connected.get(connectionId);
    if (source === undefined) {
      continue;
    }
    const folder = childKey(root, { kind: "sqlFolder", connectionId, count: 0 }, 0);
    for (const name of source.files) {
      entries.push({
        key: childKey(folder, { kind: "sqlFile", connectionId, name, path: "" }, 0),
        open: [root, folder],
        label: name,
      });
    }
    const outline = source.outline;
    if (outline === null) {
      continue;
    }
    const base =
      outline.database === null
        ? root
        : childKey(
            root,
            { kind: "database", connectionId, name: outline.database, active: true },
            0,
          );
    const baseOpen = base === root ? [root] : [root, base];
    for (const schema of outline.schemas) {
      const schemaNode: TreeNode = {
        kind: "schema",
        connectionId,
        name: schema.name,
        isDefault: false,
      };
      const schemaKey = childKey(base, schemaNode, 0);
      entries.push({ key: schemaKey, open: baseOpen, label: schema.name });
      for (const relation of schema.relations) {
        const group = childKey(
          schemaKey,
          {
            kind: "group",
            connectionId,
            schema: schema.name,
            group: relation.kind,
            count: 0,
          },
          0,
        );
        const node: TreeNode = {
          kind: "relation",
          connectionId,
          schema: schema.name,
          name: relation.name,
          relationKind: relation.kind,
          indexable: false,
          materialized: false,
        };
        entries.push({
          key: childKey(group, node, 0),
          open: [...baseOpen, schemaKey, group],
          label: relation.name,
        });
      }
    }
  }
  return entries;
}

/**
 * Where `query` matches `text`, case-insensitively: the positions of the
 * matched characters, or null. A contiguous match is preferred; otherwise the
 * query's characters must appear in order (fuzzy: `ordit` finds `order_items`).
 */
export function fuzzyMatch(query: string, text: string): number[] | null {
  if (query === "") {
    return null;
  }
  const q = query.toLowerCase();
  const t = text.toLowerCase();
  const at = t.indexOf(q);
  if (at >= 0) {
    return Array.from({ length: q.length }, (_, i) => at + i);
  }
  const positions: number[] = [];
  let from = 0;
  for (const char of q) {
    const found = t.indexOf(char, from);
    if (found < 0) {
      return null;
    }
    positions.push(found);
    from = found + 1;
  }
  return positions;
}

/** An entry the query matches. */
export type SearchMatch = {
  /** Position of the entry in the searched list (tree order). */
  index: number;
  entry: SearchEntry;
  /** Matched character positions in the entry's label. */
  positions: number[];
};

/** The entries `query` matches, in tree order. */
export function findMatches(entries: SearchEntry[], query: string): SearchMatch[] {
  const matches: SearchMatch[] = [];
  if (query.trim() === "") {
    return matches;
  }
  entries.forEach((entry, index) => {
    const positions = fuzzyMatch(query, entry.label);
    if (positions) {
      matches.push({ index, entry, positions });
    }
  });
  return matches;
}

/**
 * Where the selected row is among the entries: the entry itself (`exact`), or
 * the nearest entry it lies within (e.g. a column within its table), or none.
 */
function anchorOf(
  entries: SearchEntry[],
  selected: string | null,
): { index: number; exact: boolean } | null {
  if (selected === null) {
    return null;
  }
  let within: number | null = null;
  for (const [i, { key }] of entries.entries()) {
    if (key === selected) {
      return { index: i, exact: true };
    }
    if (isWithin(selected, key)) {
      within = i;
    }
  }
  return within === null ? null : { index: within, exact: false };
}

/**
 * The match to go to from the selected row, wrapping around:
 * - `here`: the selected row if it matches, else the next match (while typing);
 * - `next` / `previous`: the match after / before the selected row.
 */
export function stepMatch(
  matches: SearchMatch[],
  entries: SearchEntry[],
  selected: string | null,
  direction: "here" | "next" | "previous",
): SearchMatch | null {
  const first = matches.at(0);
  const last = matches.at(-1);
  if (first === undefined || last === undefined) {
    return null;
  }
  const anchor = anchorOf(entries, selected);
  if (anchor === null) {
    return direction === "previous" ? last : first;
  }
  const { index, exact } = anchor;
  if (direction === "previous") {
    // A row inside an entry comes after that entry.
    let before: SearchMatch | undefined;
    for (const m of matches) {
      if (exact ? m.index < index : m.index <= index) {
        before = m;
      }
    }
    return before ?? last;
  }
  const after = matches.find((m) =>
    direction === "here" && exact ? m.index >= index : m.index > index,
  );
  return after ?? first;
}

/** Rows whose labels match, with the matched positions (for highlighting). */
export function matchedRows(rows: Row[], matches: SearchMatch[]): Map<string, number[]> {
  const byKey = new Map<string, number[]>();
  if (matches.length === 0) {
    return byKey;
  }
  const keys = new Map(matches.map((m) => [m.entry.key, m.positions]));
  for (const row of rows) {
    const positions = keys.get(row.key);
    if (positions) {
      byKey.set(row.key, positions);
    }
  }
  return byKey;
}

/**
 * Type-ahead: the next row (after `from`, wrapping, including `from` itself
 * when `includeFrom`) whose label starts with `prefix`, case-insensitively.
 */
export function typeAheadTarget(
  rows: Row[],
  from: number,
  prefix: string,
  includeFrom: boolean,
): number | null {
  if (rows.length === 0 || prefix === "") {
    return null;
  }
  const lower = prefix.toLowerCase();
  const start = from < 0 ? 0 : includeFrom ? from : from + 1;
  for (let i = 0; i < rows.length; i++) {
    const index = (start + i) % rows.length;
    if (rows[index]?.label.toLowerCase().startsWith(lower)) {
      return index;
    }
  }
  return null;
}

/**
 * Type-ahead with the characters typed so far: further characters narrow the
 * current row's prefix; the same character typed again cycles through the rows
 * starting with it (ARIA tree pattern).
 */
export function typeAhead(rows: Row[], from: number, typed: string): number | null {
  if (typed.length <= 1) {
    return typeAheadTarget(rows, from, typed, false);
  }
  const found = typeAheadTarget(rows, from, typed, true);
  const first = typed.charAt(0);
  if (found === null && [...typed].every((c) => c === first)) {
    return typeAheadTarget(rows, from, first, false);
  }
  return found;
}

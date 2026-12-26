import type { TreeNode, TreeState } from "../backend";
import { type ChildState, childKey, isWithin, type Row } from "./model";

/**
 * Remembered tree state not applied yet, by connection id: startup never
 * connects, so what was expanded under a connection waits until it is
 * connected.
 */
export type Pending = {
  expanded: ReadonlyMap<string, readonly string[]>;
  selected: string | null;
};

/** The connection id a node key belongs to (keys start with `c:<id>`). */
export function connectionOf(key: string): string | null {
  if (!key.startsWith("c:")) {
    return null;
  }
  const slash = key.indexOf("/");
  return slash === -1 ? key.slice(2) : key.slice(2, slash);
}

/** Remembered state as pending per connection (keys of no connection are dropped). */
export function pendingFrom(state: TreeState): Pending {
  const expanded = new Map<string, string[]>();
  for (const key of state.expanded) {
    const id = connectionOf(key);
    if (id !== null) {
      expanded.set(id, [...(expanded.get(id) ?? []), key]);
    }
  }
  const selected =
    state.selected !== null && connectionOf(state.selected) !== null ? state.selected : null;
  return { expanded, selected };
}

/** Takes a connection's pending keys out (the selection too, if it is under it). */
export function takePending(
  pending: Pending,
  id: string,
): { pending: Pending; expanded: readonly string[]; selected: string | null } {
  const selected =
    pending.selected !== null && connectionOf(pending.selected) === id ? pending.selected : null;
  if (!pending.expanded.has(id) && selected === null) {
    return { pending, expanded: [], selected: null };
  }
  const rest = new Map(pending.expanded);
  rest.delete(id);
  return {
    pending: { expanded: rest, selected: selected === null ? pending.selected : null },
    expanded: pending.expanded.get(id) ?? [],
    selected,
  };
}

/** Drops what is pending for connections that no longer exist. */
export function keepConnections(pending: Pending, ids: readonly string[]): Pending {
  const known = new Set(ids);
  const gone = (id: string | null) => id === null || !known.has(id);
  const expanded = [...pending.expanded].filter(([id]) => !gone(id));
  const dropSelected = pending.selected !== null && gone(connectionOf(pending.selected));
  if (expanded.length === pending.expanded.size && !dropSelected) {
    return pending;
  }
  return { expanded: new Map(expanded), selected: dropSelected ? null : pending.selected };
}

/**
 * Is `key` (somewhere under `parent`) still there, now that `parent`'s
 * children are `nodes`? Only the level directly under `parent` is checked:
 * deeper levels are checked when their own children load. Children with an
 * error (e.g. a failed connect: SQL files and the error) or the note that the
 * connection is not connected are incomplete, so nothing counts as gone then.
 */
export function stillThere(key: string, parent: string, nodes: readonly TreeNode[]): boolean {
  if (!isWithin(key, parent) || key === parent || nodes.some(isIncomplete)) {
    return true;
  }
  return nodes.some((node, index) => isWithin(key, childKey(parent, node, index)));
}

function isIncomplete(node: TreeNode): boolean {
  return node.kind === "message" && (node.error || node.incomplete === true);
}

/** `keys` without those under `parent` that are gone; the same set if none is. */
export function withoutGone(
  keys: ReadonlySet<string>,
  parent: string,
  nodes: readonly TreeNode[],
): ReadonlySet<string> {
  const kept = [...keys].filter((key) => stillThere(key, parent, nodes));
  return kept.length === keys.size ? keys : new Set(kept);
}

/** `keys` without those that are gone below any node whose children are loaded. */
export function withoutGoneLoaded(
  keys: ReadonlySet<string>,
  children: ReadonlyMap<string, ChildState>,
): ReadonlySet<string> {
  let kept = keys;
  for (const [parent, state] of children) {
    if (state.status === "loaded") {
      kept = withoutGone(kept, parent, state.nodes);
    }
  }
  return kept;
}

/**
 * Has everything expanded and visible finished loading? Then a row that is not
 * there will not appear by itself.
 */
export function settled(rows: readonly Row[], children: ReadonlyMap<string, ChildState>): boolean {
  return rows.every(
    (row) =>
      !row.expanded ||
      row.ref === null ||
      (children.get(row.key)?.status ?? "loading") !== "loading",
  );
}

/** What to save: what is expanded or selected now, plus what still waits (keys sorted). */
export function toSave(
  expanded: ReadonlySet<string>,
  selected: string | null,
  pending: Pending,
): TreeState {
  const keys = new Set(expanded);
  for (const waiting of pending.expanded.values()) {
    for (const key of waiting) {
      keys.add(key);
    }
  }
  return { expanded: [...keys].sort(), selected: selected ?? pending.selected };
}

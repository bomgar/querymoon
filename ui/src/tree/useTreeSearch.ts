import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ConnectionSummary } from "../backend";
import {
  type ConnectedSource,
  findMatches,
  type SearchEntry,
  type SearchMatch,
  searchEntries,
  stepMatch,
} from "./search";
import type { ConnectionTreeState, TreeBackend } from "./useConnectionTree";

const NOTHING_CONNECTED: ReadonlyMap<string, ConnectedSource> = new Map();

function isConnected(connection: ConnectionSummary): boolean {
  return connection.configError === null && connection.status.state === "connected";
}

/** What a connected connection adds to the search; failures leave parts out. */
function loadSource(
  backend: Pick<TreeBackend, "children" | "outline">,
  connectionId: string,
): Promise<ConnectedSource> {
  const files = backend.children({ kind: "sqlFolder", connectionId }).then(
    (nodes) => nodes.flatMap((node) => (node.kind === "sqlFile" ? [node.name] : [])),
    () => [],
  );
  const outline = backend.outline(connectionId).catch(() => null);
  return Promise.all([files, outline]).then(([files, outline]) => ({ files, outline }));
}

/**
 * The tree's search: finds connections and, in connected connections, SQL
 * files, schemas, tables and views (also those not loaded in the tree yet),
 * and jumps to them in the tree. What is searched is loaded when a search
 * starts and again when connections change; searching never connects.
 */
export function useTreeSearch(
  tree: Pick<ConnectionTreeState, "connections" | "selected" | "reveal">,
  backend: Pick<TreeBackend, "children" | "outline">,
) {
  const [query, setQuery] = useState("");
  const [sources, setSources] = useState<ReadonlyMap<string, ConnectedSource> | null>(null);
  const searching = query.trim() !== "";
  const { connections, reveal } = tree;

  useEffect(() => {
    if (!searching) {
      setSources(null);
      return;
    }
    let alive = true;
    const connected = connections.filter(isConnected);
    Promise.all(
      connected.map((c) => loadSource(backend, c.id).then((source) => [c.id, source] as const)),
    ).then((loaded) => {
      if (alive) {
        setSources(new Map(loaded));
      }
    });
    return () => {
      alive = false;
    };
  }, [searching, connections, backend]);

  // Until the connected connections are loaded, their names are searched. What
  // was loaded for a connection that is no longer connected is left out: jumping
  // there would expand (and so connect) it again.
  const entries: SearchEntry[] = useMemo(() => {
    const live = new Map(
      [...(sources ?? NOTHING_CONNECTED)].filter(([id]) =>
        connections.some((c) => c.id === id && isConnected(c)),
      ),
    );
    return searchEntries(connections, live);
  }, [connections, sources]);
  const matches: SearchMatch[] = useMemo(() => findMatches(entries, query), [entries, query]);

  const selected = useRef(tree.selected);
  selected.current = tree.selected;
  const go = useCallback(
    (direction: "here" | "next" | "previous") => {
      const match = stepMatch(matches, entries, selected.current, direction);
      if (match) {
        reveal(match.entry.open, match.entry.key);
      }
    },
    [matches, entries, reveal],
  );

  // After typing, stay on or move to a match: at once (connection names) and
  // again when the connected connections' files and objects have arrived. Later
  // reloads (the connection list changes often) leave the selection alone.
  // The pending jump names its query: an effect of an earlier render, which
  // React may run after the change but before rendering it, leaves it alone.
  const jumpPending = useRef<string | null>(null);
  const changeQuery = useCallback((next: string) => {
    jumpPending.current = next;
    setQuery(next);
  }, []);
  const loaded = sources !== null;
  useEffect(() => {
    if (jumpPending.current !== query) {
      return;
    }
    if (searching) {
      go("here");
    }
    if (loaded || !searching) {
      jumpPending.current = null;
    }
  }, [query, searching, loaded, go]);

  const position = matches.findIndex((m) => m.entry.key === tree.selected);
  return {
    query,
    setQuery: changeQuery,
    matches,
    /** 1-based position of the selected row among the matches, or null. */
    current: position < 0 ? null : position + 1,
    /** Whether connected connections' files and objects are still being loaded. */
    loading: searching && sources === null,
    /** Usable connections that are not searched because they are not connected. */
    notSearched: connections.filter((c) => c.configError === null && !isConnected(c)).length,
    next: () => go("next"),
    previous: () => go("previous"),
  };
}

export type TreeSearchState = ReturnType<typeof useTreeSearch>;

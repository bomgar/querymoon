import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  type CatalogOutline,
  type ConnectionSummary,
  catalogOutline,
  connectionChildren,
  disconnectConnection,
  getTreeState,
  listConnections,
  type NodeRef,
  onConnectionsChanged,
  onTreeReveal,
  type RevealTarget,
  refreshCatalog,
  reloadConnectionChildren,
  saveTreeState,
  switchDatabase,
  type TreeNode,
  type TreeState,
} from "../backend";
import { describeError } from "../errorForwarding";
import { type ChildState, connectionKey, flatten, isWithin, type Row } from "./model";
import {
  keepConnections,
  type Pending,
  pendingFrom,
  settled,
  stillThere,
  takePending,
  toSave,
  withoutGone,
  withoutGoneLoaded,
} from "./remembered";

export type TreeBackend = {
  list: () => Promise<ConnectionSummary[]>;
  children: (node: NodeRef) => Promise<TreeNode[]>;
  /** A connection's children after files changed: does not involve the user to connect. */
  reloadChildren: (id: string) => Promise<TreeNode[]>;
  disconnect: (id: string) => Promise<void>;
  onChanged: (handler: () => void) => Promise<() => void>;
  /** Drops cached schema metadata of a connection. */
  refresh: (id: string) => Promise<void>;
  /** Requests to show a table or view (e.g. "go to definition" in the editor). */
  onReveal: (handler: (target: RevealTarget) => void) => Promise<() => void>;
  /** Switches a PostgreSQL connection to another database (its session reconnects). */
  switchDatabase: (id: string, database: string) => Promise<void>;
  /** A connected connection's schemas, tables and views (for the search); null if not connected. */
  outline: (id: string) => Promise<CatalogOutline | null>;
  /** The remembered expanded and selected nodes (of this working directory). */
  loadState: () => Promise<TreeState>;
  saveState: (state: TreeState) => Promise<void>;
};

export const defaultTreeBackend: TreeBackend = {
  list: listConnections,
  children: connectionChildren,
  reloadChildren: reloadConnectionChildren,
  disconnect: disconnectConnection,
  onChanged: onConnectionsChanged,
  refresh: refreshCatalog,
  onReveal: onTreeReveal,
  switchDatabase,
  outline: catalogOutline,
  loadState: getTreeState,
  saveState: saveTreeState,
};

/** How long the tree waits after a change before saving its state. */
export const SAVE_DELAY_MS = 300;

const NO_CONNECTIONS: ConnectionSummary[] = [];

/** Key of a database node (PostgreSQL) under its connection. */
export function databaseKey(connectionId: string, database: string): string {
  return `${connectionKey(connectionId)}/db:${database}`;
}

/** Keys of the nodes from a connection down to a relation. */
export function revealKeys(target: RevealTarget): { open: string[]; relation: string } {
  const root = connectionKey(target.connectionId);
  const database =
    target.database === null ? null : databaseKey(target.connectionId, target.database);
  const schema = `${database ?? root}/s:${target.schema}`;
  const group = `${schema}/g:${target.kind}`;
  const open = database === null ? [root, schema, group] : [root, database, schema, group];
  return { open, relation: `${group}/r:${target.relation}` };
}

/**
 * State of the connection tree. Children load lazily: any expanded, visible node
 * without cached children is loaded. Refreshing therefore only drops cache
 * entries; whatever is expanded reloads itself.
 */
export function useConnectionTree(backend: TreeBackend = defaultTreeBackend) {
  const [connections, setConnections] = useState<ConnectionSummary[] | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const [children, setChildren] = useState<ReadonlyMap<string, ChildState>>(new Map());
  const [selected, setSelected] = useState<string | null>(null);
  // A revealed row to scroll into view once it is loaded.
  const [revealing, setRevealing] = useState<string | null>(null);
  // Remembered state waiting for its connection to be connected; null until loaded.
  const [pending, setPending] = useState<Pending | null>(null);
  // Bumped whenever a key's cache entry is dropped, so late results are ignored.
  const generations = useRef(new Map<string, number>());
  const active = useRef(true);
  // Connections to load again because files changed, not for the user.
  const quiet = useRef(new Set<string>());
  // Connections whose files changed while they were loading: loaded again after
  // that, so connecting (a password command may take minutes) is not lost.
  const outdated = useRef(new Set<string>());

  const reloadList = useCallback(() => {
    backend.list().then(
      (list) => {
        if (active.current) {
          setConnections(list);
          setListError(null);
        }
      },
      (err: unknown) => active.current && setListError(describeError(err)),
    );
  }, [backend]);

  /** Drops cached children for keys matching `predicate` (they reload if expanded). */
  const invalidate = useCallback((predicate: (key: string) => boolean) => {
    setChildren((current) => {
      const next = new Map(current);
      for (const key of current.keys()) {
        if (predicate(key)) {
          next.delete(key);
          generations.current.set(key, (generations.current.get(key) ?? 0) + 1);
        }
      }
      return next;
    });
  }, []);

  const rows: Row[] = useMemo(
    () => flatten(connections ?? [], expanded, children),
    [connections, expanded, children],
  );

  const latestTree = useRef({ expanded, children });
  useEffect(() => {
    latestTree.current = { expanded, children };
  });

  /** Drops a connection's children because its files changed. */
  const reloadQuietly = useCallback(
    (root: string) => {
      if (latestTree.current.expanded.has(root)) {
        quiet.current.add(root);
      }
      invalidate((key) => key === root);
    },
    [invalidate],
  );

  // Load children of expanded rows that have none cached.
  useEffect(() => {
    for (const row of rows) {
      if (!row.expanded || !row.ref || children.has(row.key)) {
        continue;
      }
      const key = row.key;
      const generation = generations.current.get(key) ?? 0;
      setChildren((current) => new Map(current).set(key, { status: "loading" }));
      const isConnection = row.item.type === "connection";
      const settle = (state: ChildState) => {
        if (active.current && (generations.current.get(key) ?? 0) === generation) {
          setChildren((current) => new Map(current).set(key, state));
          if (state.status === "loaded") {
            // Forget what was expanded or selected below and no longer exists.
            setExpanded((current) => withoutGone(current, key, state.nodes));
            setSelected((current) =>
              current === null || stillThere(current, key, state.nodes) ? current : null,
            );
          }
          if (outdated.current.delete(key)) {
            reloadQuietly(key);
          }
        }
        if (isConnection) {
          // Expanding a connection connects: show its new status.
          reloadList();
        }
      };
      const reload = quiet.current.delete(key) && row.ref.kind === "connection";
      const load = reload
        ? backend.reloadChildren(row.ref.connectionId)
        : backend.children(row.ref);
      load.then(
        (nodes) => settle({ status: "loaded", nodes }),
        (err: unknown) => settle({ status: "error", message: describeError(err) }),
      );
    }
  }, [rows, children, backend, reloadList, reloadQuietly]);

  useEffect(() => {
    active.current = true;
    reloadList();
    let unlisten: (() => void) | undefined;
    backend
      .onChanged(() => {
        reloadList();
        // Files may have changed: refresh connection roots and SQL folders.
        invalidate((key) => key.endsWith("/sql"));
        for (const [key, state] of latestTree.current.children) {
          if (!/^c:[^/]+$/.test(key)) {
            continue;
          }
          if (state.status === "loading") {
            outdated.current.add(key);
          } else {
            reloadQuietly(key);
          }
        }
      })
      .then((u) => {
        if (active.current) {
          unlisten = u;
        } else {
          u();
        }
      })
      .catch(() => {});
    return () => {
      active.current = false;
      unlisten?.();
    };
  }, [backend, reloadList, invalidate, reloadQuietly]);

  useEffect(() => {
    let alive = true;
    const restore = (state: TreeState) => alive && setPending(pendingFrom(state));
    backend.loadState().then(restore, () => restore({ expanded: [], selected: null }));
    return () => {
      alive = false;
    };
  }, [backend]);

  // Restore what was remembered under connections once they are connected;
  // forget what was remembered for connections that no longer exist.
  useEffect(() => {
    if (pending === null || connections === null) {
      return;
    }
    let next = keepConnections(
      pending,
      connections.map((c) => c.id),
    );
    const open: string[] = [];
    let select: string | null = null;
    for (const connection of connections) {
      if (connection.status.state === "connected") {
        const taken = takePending(next, connection.id);
        next = taken.pending;
        open.push(...taken.expanded);
        select = taken.selected ?? select;
      }
    }
    if (next === pending) {
      return;
    }
    setPending(next);
    if (open.length > 0) {
      // Children loaded before (the connection's own) are not checked again.
      const restored = withoutGoneLoaded(new Set(open), children);
      setExpanded((current) => new Set([...current, ...restored]));
    }
    // A selection below a node that is gone is not restored.
    if (
      select !== null &&
      selected === null &&
      withoutGoneLoaded(new Set([select]), children).size > 0
    ) {
      setSelected(select);
      setRevealing(select);
    }
  }, [pending, connections, selected, children]);

  // Save (debounced) once the remembered state is loaded, so it is never
  // overwritten before.
  // Unchanged state is not written (startup does not create the file).
  const saved = useRef<string | null>(null);
  const latest = useRef<TreeState | null>(null);
  useEffect(() => {
    if (pending === null) {
      return;
    }
    const state = toSave(expanded, selected, pending);
    const text = JSON.stringify(state);
    if (saved.current === null || saved.current === text) {
      saved.current = text;
      latest.current = null;
      return;
    }
    latest.current = state;
    const timer = setTimeout(() => {
      latest.current = null;
      saved.current = text;
      backend.saveState(state).catch(() => {});
    }, SAVE_DELAY_MS);
    return () => clearTimeout(timer);
  }, [backend, expanded, selected, pending]);
  // Whatever is still waiting is saved when the tree goes away.
  useEffect(
    () => () => {
      if (latest.current !== null) {
        backend.saveState(latest.current).catch(() => {});
        latest.current = null;
      }
    },
    [backend],
  );

  // A revealed row that is not there once everything loaded (e.g. a restored
  // selection below a collapsed node) is not waited for: it would jump there
  // whenever it appears later.
  useEffect(() => {
    if (revealing !== null && settled(rows, children) && !rows.some((r) => r.key === revealing)) {
      setRevealing(null);
    }
  }, [revealing, rows, children]);

  /** Selects a row; a remembered selection still waiting is then dropped. */
  const select = useCallback((key: string | null) => {
    setSelected(key);
    setPending((current) =>
      current === null || current.selected === null ? current : { ...current, selected: null },
    );
  }, []);

  /** Expands `open`, selects `key` and scrolls to it once it is loaded. */
  const reveal = useCallback((open: string[], key: string) => {
    setExpanded((current) => new Set([...current, ...open]));
    setSelected(key);
    setRevealing(key);
  }, []);

  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | undefined;
    backend
      .onReveal((target) => {
        const { open, relation } = revealKeys(target);
        reveal(open, relation);
      })
      .then((u) => {
        if (alive) {
          unlisten = u;
        } else {
          u();
        }
      })
      .catch(() => {});
    return () => {
      alive = false;
      unlisten?.();
    };
  }, [backend, reveal]);

  const setOpen = useCallback((row: Row, open: boolean) => {
    if (!row.ref) {
      return;
    }
    quiet.current.delete(row.key);
    setExpanded((current) => {
      const next = new Set(current);
      if (open) {
        next.add(row.key);
      } else {
        next.delete(row.key);
      }
      return next;
    });
  }, []);

  const refreshConnection = useCallback(
    (id: string) => {
      backend
        .refresh(id)
        .catch(() => {})
        .finally(() => {
          invalidate((key) => isWithin(key, connectionKey(id)));
          reloadList();
        });
    },
    [backend, invalidate, reloadList],
  );

  const disconnect = useCallback(
    (id: string) => {
      const root = connectionKey(id);
      backend
        .disconnect(id)
        .catch(() => {})
        .finally(() => {
          setExpanded((current) => new Set([...current].filter((k) => !isWithin(k, root))));
          invalidate((key) => isWithin(key, root));
          reloadList();
        });
    },
    [backend, invalidate, reloadList],
  );

  /**
   * Switches a connection to another database: what was loaded or expanded
   * under the connection is dropped, and the new database is expanded and
   * selected.
   */
  const switchTo = useCallback(
    (id: string, database: string): Promise<void> => {
      const root = connectionKey(id);
      return backend.switchDatabase(id, database).then(() => {
        const key = databaseKey(id, database);
        setExpanded(
          (current) => new Set([...[...current].filter((k) => !isWithin(k, root)), root, key]),
        );
        setSelected(key);
        invalidate((k) => isWithin(k, root));
        reloadList();
      });
    },
    [backend, invalidate, reloadList],
  );

  return {
    rows,
    /** All connections, in tree order (empty until loaded). */
    connections: connections ?? NO_CONNECTIONS,
    loaded: connections !== null,
    listError,
    children,
    selected,
    select,
    expand: (row: Row) => setOpen(row, true),
    collapse: (row: Row) => setOpen(row, false),
    toggle: (row: Row) => setOpen(row, !row.expanded),
    refreshConnection,
    disconnect,
    switchDatabase: switchTo,
    reload: reloadList,

    reveal,
    /** Key of a revealed row waiting to be scrolled into view. */
    revealing,
    revealDone: () => setRevealing(null),
  };
}

export type ConnectionTreeState = ReturnType<typeof useConnectionTree>;

import { IconChevronDown, IconChevronRight } from "@tabler/icons-react";
import {
  type KeyboardEvent,
  type MouseEvent,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { ActiveBuffer, DdlObject } from "../backend";
import { keys, panelKey } from "../panelKeys";
import { isMac as onMac } from "../platform";
import { UiSizesContext } from "../uiSizes";
import { useVirtualRows } from "../useVirtualRows";
import styles from "./ConnectionTree.module.css";
import { ContextMenu, type MenuGroup, type MenuItem } from "./ContextMenu";
import { RowIcon } from "./icons";
import { ddlTargetOf, displayRows, type Row } from "./model";
import { subtreeScroll } from "./scroll";
import { matchedRows } from "./search";
import { shortcutLabel, type TreeShortcut, treeShortcut } from "./shortcuts";
import { TreeSearchBox } from "./TreeSearchBox";
import type { ConnectionTreeState } from "./useConnectionTree";
import type { TreeSearchState } from "./useTreeSearch";

export type ConnectionActions = {
  onNew: () => void;
  onEdit: (id: string) => void;
  onDelete: (id: string) => void;
  onOpenFile: (path: string) => void;
  onNewFile: (connectionId: string) => void;
  /** A SQL file by its connection and file name. */
  onRenameFile: (connectionId: string, name: string) => void;
  onDuplicateFile: (connectionId: string, name: string) => void;
  onDeleteFile: (connectionId: string, name: string) => void;
  /** Puts a SQL file on the clipboard; `cut`: pasting moves it. */
  onCopyFile: (connectionId: string, name: string, cut: boolean) => void;
  /** Pastes the clipboard's files into a connection's SQL files. */
  onPasteFiles: (connectionId: string) => void;
  /** Copies the name of a database object. */
  onCopyName: (connectionId: string, name: string) => void;
  /** Makes a schema the connection's default (`null` clears it). */
  onSetDefaultSchema: (connectionId: string, schema: string | null) => void;
  /** The DDL of a database object: shown in Neovim, copied, saved, appended. */
  onShowDdl: (connectionId: string, object: DdlObject) => void;
  onCopyDdl: (connectionId: string, object: DdlObject) => void;
  onNewDdlFile: (connectionId: string, object: DdlObject) => void;
  onAppendDdl: (connectionId: string, object: DdlObject, name: string) => void;
  /** The names of a connection's SQL files (to append to). */
  sqlFiles: (connectionId: string) => Promise<string[]>;
};

/** The schema node of a row, if it is one. */
function schemaOf(row: Row): { name: string; isDefault: boolean } | null {
  return row.item.type === "node" && row.item.node.kind === "schema" ? row.item.node : null;
}

/** A database row (PostgreSQL), if it is one. */
function databaseOf(row: Row): { name: string; active: boolean } | null {
  return row.item.type === "node" && row.item.node.kind === "database" ? row.item.node : null;
}

/** The SQL file node of a row, if it is a SQL file. */
function sqlFileNodeOf(row: Row): { name: string; path: string } | null {
  return row.item.type === "node" && row.item.node.kind === "sqlFile" ? row.item.node : null;
}

/** The SQL file path of a row, if it is a SQL file. */
function sqlFileOf(row: Row): string | null {
  return sqlFileNodeOf(row)?.path ?? null;
}

/** The name of a database object's row, to copy (none for folders and messages). */
function objectNameOf(row: Row): string | null {
  if (row.item.type !== "node") {
    return null;
  }
  const node = row.item.node;
  switch (node.kind) {
    case "database":
    case "schema":
    case "relation":
    case "routine":
    case "sequence":
    case "column":
    case "index":
    case "trigger":
      return node.name;
    case "constraint":
      return node.name ?? null;
    default:
      return null;
  }
}

/** The connection a row pastes files into: the connection, its SQL files and their folder. */
function pasteTargetOf(row: Row): string | null {
  if (row.item.type === "connection") {
    return row.item.connection.configError ? null : row.item.connection.id;
  }
  const node = row.item.node;
  return node.kind === "sqlFolder" || node.kind === "sqlFile" ? node.connectionId : null;
}

/** The connection a row belongs to (columns, indexes, … by their parents). */
function connectionIdOf(row: Row, rows: Row[]): string | null {
  if (row.item.type === "connection") {
    return row.item.connection.id;
  }
  const node = row.item.node;
  if ("connectionId" in node) {
    return node.connectionId;
  }
  const parent = rows.find((r) => r.key === row.parentKey);
  return parent ? connectionIdOf(parent, rows) : null;
}

function rowDomId(key: string): string {
  return `tree-row-${key.replace(/[^a-zA-Z0-9_-]/g, (c) => `_${c.charCodeAt(0).toString(16)}`)}`;
}

/** A label with the characters at `positions` marked (search matches). */
function Highlighted({ text, positions }: { text: string; positions: number[] | undefined }) {
  if (!positions || positions.length === 0) {
    return <>{text}</>;
  }
  const marked = new Set(positions);
  const parts: { text: string; mark: boolean }[] = [];
  // By UTF-16 unit, as the positions count.
  text.split("").forEach((char, i) => {
    const mark = marked.has(i);
    const last = parts.at(-1);
    if (last && last.mark === mark) {
      last.text += char;
    } else {
      parts.push({ text: char, mark });
    }
  });
  return (
    <>
      {parts.map((part, i) =>
        part.mark ? (
          // biome-ignore lint/suspicious/noArrayIndexKey: parts are positional
          <mark key={i} className={styles.match}>
            {part.text}
          </mark>
        ) : (
          part.text
        ),
      )}
    </>
  );
}

/** Status dot / warning shown in front of a connection's label. */
function StatusMark({ row }: { row: Row }) {
  if (row.item.type !== "connection") {
    return null;
  }
  const { configError, status } = row.item.connection;
  if (configError) {
    return (
      <span
        role="img"
        className={styles.status}
        data-state="invalid"
        title={configError}
        aria-label="invalid configuration"
      />
    );
  }
  const title = status.state === "failed" ? status.message : status.state;
  return (
    <span
      role="img"
      className={styles.status}
      data-state={status.state}
      title={title}
      aria-label={title}
    />
  );
}

/** The connection tree: connections, their SQL files and database objects. */
export function ConnectionTree({
  tree,
  actions,
  active,
  search,
  isMac = onMac,
  onHelp,
}: {
  tree: ConnectionTreeState;
  actions: ConnectionActions;
  /** The buffer shown in Neovim: its file and connection are highlighted. */
  active?: ActiveBuffer;
  /** The search box above the tree (none without). */
  search?: TreeSearchState;
  /** Cmd instead of Ctrl in shortcuts. */
  isMac?: boolean;
  onHelp?: () => void;
}) {
  const [menu, setMenu] = useState<{ x: number; y: number; row: Row } | null>(null);
  const { rowHeight } = useContext(UiSizesContext);
  const treeRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const expanding = useRef<string | null>(null);
  const pendingG = useRef(false);
  const { rows: flat, children, selected } = tree;
  const { rows, entries, indices } = useMemo(() => displayRows(flat, children), [flat, children]);
  const virtual = useVirtualRows(
    treeRef,
    entries.length,
    rowHeight,
    selected ? indices.get(selected) : undefined,
  );
  const index = useMemo(() => rows.findIndex((r) => r.key === selected), [rows, selected]);
  const matches = search?.matches;
  const highlights = useMemo(
    () => (matches ? matchedRows(rows, matches) : undefined),
    [rows, matches],
  );

  // Scroll a revealed row into view once its parents have loaded.
  const { revealing, revealDone } = tree;
  useEffect(() => {
    const target = revealing ? indices.get(revealing) : undefined;
    if (target !== undefined) {
      expanding.current = null;
      virtual.scrollToIndex(target, { align: "center" });
      revealDone();
    }
  }, [revealing, indices, virtual, revealDone]);

  // Bring a node the user expanded into view with its subtree: the "Loading…"
  // row, its children, and what is restored below them later. Followed until
  // the user scrolls, clicks or types in the tree's scroll area.
  const { loaded } = tree;
  const empty = rows.length === 0;
  useEffect(() => {
    // The tree (and its scroll area) is shown once there are connections.
    const container = loaded && !empty ? treeRef.current : null;
    if (!container) {
      return;
    }
    // Native listeners run before React's (on the root), so an expand by
    // mouse or key starts following after they stopped the previous one.
    const stop = () => {
      expanding.current = null;
    };
    const events = ["wheel", "mousedown", "keydown", "touchstart"] as const;
    for (const event of events) {
      container.addEventListener(event, stop);
    }
    return () => {
      for (const event of events) {
        container.removeEventListener(event, stop);
      }
    };
  }, [loaded, empty]);
  useEffect(() => {
    const key = expanding.current;
    if (key === null) {
      return;
    }
    const at = indices.get(key);
    const container = treeRef.current;
    if (at === undefined || !entries[at]?.row?.expanded || !container) {
      expanding.current = null;
      return;
    }
    // A tall subtree only needs its first viewport to determine the scroll.
    const { clientHeight, scrollTop } = container;
    const top = at * rowHeight;
    const level = entries[at].level;
    let end = at + 1;
    while ((entries[end]?.level ?? 0) > level && (end - at) * rowHeight < clientHeight) {
      end++;
    }
    const delta = subtreeScroll(
      { top: scrollTop, bottom: scrollTop + clientHeight },
      { top, bottom: end * rowHeight },
    );
    if (delta !== 0) container.scrollTop += delta;
  }, [entries, indices, rowHeight]);

  /** Expands a row and scrolls what it shows into view. */
  const expand = (row: Row) => {
    expanding.current = row.key;
    tree.expand(row);
  };
  /** Expands or collapses a row (see `expand`). */
  const toggle = (row: Row) => (row.expanded ? tree.collapse(row) : expand(row));

  if (tree.listError) {
    return (
      <p className={`${styles.empty} ${styles.error}`} role="alert">
        Cannot list connections: {tree.listError}
      </p>
    );
  }
  if (!tree.loaded) {
    return <p className={styles.empty}>Loading connections…</p>;
  }
  if (rows.length === 0) {
    return (
      <div className={styles.empty}>
        <p>No connections yet.</p>
        <button type="button" onClick={actions.onNew}>
          New connection
        </button>
      </div>
    );
  }

  const current = index >= 0 ? rows[index] : undefined;

  /** What a shortcut does on a row (null: nothing there). */
  const shortcutAction = (row: Row, shortcut: TreeShortcut): (() => void) | null => {
    const id = connectionIdOf(row, rows);
    if (!id) {
      return null;
    }
    const file = sqlFileNodeOf(row);
    const target = pasteTargetOf(row);
    const name = objectNameOf(row);
    switch (shortcut) {
      case "copy":
        if (file) {
          return () => actions.onCopyFile(id, file.name, false);
        }
        return name === null ? null : () => actions.onCopyName(id, name);
      case "cut":
        return file ? () => actions.onCopyFile(id, file.name, true) : null;
      case "paste":
        return target === null ? null : () => actions.onPasteFiles(target);
      case "rename":
        return file ? () => actions.onRenameFile(id, file.name) : null;
      case "delete":
        return file ? () => actions.onDeleteFile(id, file.name) : null;
    }
  };

  /** A context menu entry for a shortcut that applies to the row. */
  const shortcutItem = (row: Row, shortcut: TreeShortcut) => ({
    onSelect: () => shortcutAction(row, shortcut)?.(),
    shortcut: shortcutLabel(shortcut, isMac),
  });

  /** The engine tag of a connection (`postgres`, ...), if known. */
  const engineOf = (id: string | null): string | null => {
    const connection = rows.find(
      (r) => r.item.type === "connection" && r.item.connection.id === id,
    );
    return connection?.item.type === "connection" ? connection.item.connection.engine : null;
  };

  /** Show, copy, save or append the DDL of a database object (empty for other rows). */
  const ddlItems = (row: Row, id: string): MenuItem[] => {
    const parent = rows.find((r) => r.key === row.parentKey);
    const target = ddlTargetOf(row, parent, engineOf(id));
    if (!target) {
      return [];
    }
    const { object } = target;
    return [
      { label: "Show DDL", onSelect: () => actions.onShowDdl(id, object) },
      { label: "Copy DDL", onSelect: () => actions.onCopyDdl(id, object) },
      { label: "Save DDL to new SQL file…", onSelect: () => actions.onNewDdlFile(id, object) },
      {
        label: "Append DDL to SQL file",
        submenu: () =>
          actions.sqlFiles(id).then((names) =>
            names.length === 0
              ? [{ label: "No SQL files yet", disabled: true }]
              : names.map((name) => ({
                  label: name,
                  onSelect: () => actions.onAppendDdl(id, object, name),
                })),
          ),
      },
    ];
  };

  /** The context menu of a row, in groups (none for rows without one). */
  const menuGroups = (row: Row): MenuGroup[] => {
    const id = connectionIdOf(row, rows);
    if (!id || (row.item.type === "node" && row.item.node.kind === "message")) {
      return [];
    }
    if (row.item.type !== "connection") {
      const refresh = [{ label: "Refresh connection", onSelect: () => tree.refreshConnection(id) }];
      const file = sqlFileNodeOf(row);
      if (file) {
        return [
          [{ label: "Open", onSelect: () => actions.onOpenFile(file.path) }],
          [
            { ...shortcutItem(row, "cut"), label: "Cut" },
            { ...shortcutItem(row, "copy"), label: "Copy" },
            { ...shortcutItem(row, "paste"), label: "Paste" },
          ],
          [
            { ...shortcutItem(row, "rename"), label: "Rename…" },
            { label: "Duplicate…", onSelect: () => actions.onDuplicateFile(id, file.name) },
          ],
          refresh,
          [{ ...shortcutItem(row, "delete"), label: "Delete…", danger: true }],
        ];
      }
      if (row.item.node.kind === "sqlFolder") {
        return [
          [
            { label: "New SQL file…", onSelect: () => actions.onNewFile(id) },
            { ...shortcutItem(row, "paste"), label: "Paste" },
          ],
          refresh,
        ];
      }
      const copyName =
        objectNameOf(row) === null ? [] : [{ ...shortcutItem(row, "copy"), label: "Copy name" }];
      const database = databaseOf(row);
      if (database && !database.active) {
        return [
          [
            {
              label: "Switch to database",
              onSelect: () => void tree.switchDatabase(id, database.name),
            },
          ],
          copyName,
          refresh,
        ];
      }
      const schema = schemaOf(row);
      const kind = engineOf(id);
      // A MySQL server's databases are its schemas.
      const level = kind === "mysql" ? "database" : "schema";
      if (schema && (kind === "postgres" || kind === "mysql")) {
        return [
          [
            schema.isDefault
              ? {
                  label: `Clear default ${level}`,
                  onSelect: () => actions.onSetDefaultSchema(id, null),
                }
              : {
                  label: `Use as default ${level}`,
                  onSelect: () => actions.onSetDefaultSchema(id, schema.name),
                },
          ],
          copyName,
          refresh,
        ];
      }
      return [ddlItems(row, id), copyName, refresh];
    }
    const { status, configError } = row.item.connection;
    const usable: MenuGroup[] = configError
      ? []
      : [
          [
            status.state === "connected"
              ? { label: "Disconnect", onSelect: () => tree.disconnect(id) }
              : { label: "Connect", onSelect: () => expand(row) },
            { label: "Refresh", onSelect: () => tree.refreshConnection(id) },
          ],
          [
            { label: "New SQL file…", onSelect: () => actions.onNewFile(id) },
            { ...shortcutItem(row, "paste"), label: "Paste" },
          ],
        ];
    return [
      ...usable,
      [
        { label: "Edit…", onSelect: () => actions.onEdit(id) },
        { label: "Delete…", onSelect: () => actions.onDelete(id), danger: true },
      ],
    ];
  };

  const openMenu = (row: Row, x: number, y: number) => {
    if (menuGroups(row).some((group) => group.length > 0)) {
      tree.select(row.key);
      setMenu({ x, y, row });
    }
  };

  /** Double-click / Enter: expands, opens a file or switches to a database. */
  const activate = (row: Row) => {
    if (row.ref) {
      toggle(row);
      return;
    }
    const file = sqlFileOf(row);
    const database = databaseOf(row);
    const id = connectionIdOf(row, rows);
    if (file) {
      actions.onOpenFile(file);
    } else if (database && id) {
      void tree.switchDatabase(id, database.name);
    }
  };

  const onContextMenu = (event: MouseEvent, row: Row) => {
    event.preventDefault();
    openMenu(row, event.clientX, event.clientY);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const key = panelKey(event);
    const first = pendingG.current && key === "g";
    pendingG.current = key === "g" && !first;
    switch (first ? "Home" : key) {
      case "g":
        break;
      case keys.help:
        onHelp?.();
        break;
      case keys.down:
      case keys.up: {
        const half = Math.max(1, Math.floor(event.currentTarget.clientHeight / (2 * rowHeight)));
        move(index + (key === keys.down ? half : -half));
        break;
      }
      case "/":
      case "Ctrl+f":
      case "Ctrl+F":
        if (!search) return;
        searchRef.current?.focus();
        searchRef.current?.select();
        break;
      case "ArrowDown":
        move(index + 1);
        break;
      case "ArrowUp":
        move(index < 0 ? 0 : index - 1);
        break;
      case "Home":
        move(0);
        break;
      case "End":
        move(rows.length - 1);
        break;
      case "ArrowRight":
        if (current?.ref && !current.expanded) {
          expand(current);
        } else if (current?.expanded && rows[index + 1]?.parentKey === current.key) {
          move(index + 1);
        }
        break;
      case "ArrowLeft":
        if (current?.expanded) {
          tree.collapse(current);
        } else if (current?.parentKey) {
          move(rows.findIndex((row) => row.key === current.parentKey));
        }
        break;
      case "Enter":
        if (current) {
          activate(current);
        }
        break;
      case "ContextMenu":
        if (current) {
          virtual.scrollToIndex(indices.get(current.key) ?? 0);
          const rect = document.getElementById(rowDomId(current.key))?.getBoundingClientRect();
          openMenu(current, rect?.left ?? 0, rect?.bottom ?? 0);
        } else {
          return;
        }
        break;
      default: {
        const shortcut = key === keys.copy ? "copy" : treeShortcut(event, isMac);
        if (shortcut && event.repeat) {
          // A held key does it once (one paste, one dialog).
          break;
        }
        if (shortcut) {
          const action = current && shortcutAction(current, shortcut);
          if (!action) {
            return;
          }
          action();
        } else {
          return;
        }
      }
    }
    event.preventDefault();
  };

  const move = (to: number) => {
    const row = rows[Math.max(0, Math.min(rows.length - 1, to))];
    if (row) {
      tree.select(row.key);
      const target = indices.get(row.key);
      if (target !== undefined) virtual.scrollToIndex(target);
    }
  };

  return (
    <>
      {search && (
        <TreeSearchBox
          search={search}
          inputRef={searchRef}
          onLeave={() => treeRef.current?.focus()}
        />
      )}
      <div
        data-pane-target=""
        ref={treeRef}
        className={styles.tree}
        role="tree"
        aria-label="Connections"
        tabIndex={0}
        aria-activedescendant={current ? rowDomId(current.key) : undefined}
        onKeyDown={onKeyDown}
        onBlur={() => {
          pendingG.current = false;
        }}
      >
        <div role="none" style={{ height: virtual.getTotalSize(), position: "relative" }}>
          {virtual.getVirtualItems().map(({ index, start }) => {
            const entry = entries[index];
            if (!entry) return null;
            const style = { top: start, paddingLeft: indent(entry.level) };
            if (!entry.row) {
              const failed = entry.error !== undefined;
              return (
                <div
                  key={entry.key}
                  className={`${styles.row} ${styles.message} ${failed ? styles.error : ""}`}
                  role={failed ? "alert" : undefined}
                  style={style}
                >
                  <span className={styles.label} title={entry.error}>
                    {entry.error ?? "Loading…"}
                  </span>
                </div>
              );
            }
            const { row } = entry;
            const isMessage = row.item.type === "node" && row.item.node.kind === "message";
            const file = sqlFileOf(row);
            const isActiveFile = file !== null && file === active?.path;
            const isActiveConnection =
              row.item.type === "connection" && row.item.connection.id === active?.connectionId;
            return (
              /* biome-ignore lint/a11y/useKeyWithClickEvents: keyboard navigation is handled by the tree */
              <div
                key={row.key}
                aria-posinset={entry.position}
                aria-setsize={entry.size}
                id={rowDomId(row.key)}
                tabIndex={-1}
                onFocus={() => treeRef.current?.focus({ preventScroll: true })}
                role="treeitem"
                aria-level={row.level}
                aria-expanded={row.ref ? row.expanded : undefined}
                aria-selected={row.key === tree.selected}
                className={isMessage ? `${styles.row} ${styles.message}` : styles.row}
                data-active={isActiveFile || undefined}
                data-active-connection={isActiveConnection || undefined}
                data-default-schema={schemaOf(row)?.isDefault || undefined}
                data-active-database={databaseOf(row)?.active || undefined}
                style={style}
                onClick={() => tree.select(row.key)}
                onDoubleClick={() => activate(row)}
                onContextMenu={(event) => onContextMenu(event, row)}
              >
                <span
                  className={styles.chevron}
                  aria-hidden="true"
                  onClick={(event) => {
                    event.stopPropagation();
                    tree.select(row.key);
                    if (row.ref) {
                      toggle(row);
                    }
                  }}
                  onDoubleClick={(event) => {
                    // Both clicks already toggled; the row would toggle once more.
                    if (row.ref) {
                      event.stopPropagation();
                    }
                  }}
                >
                  {row.ref &&
                    (row.expanded ? <IconChevronDown size={12} /> : <IconChevronRight size={12} />)}
                </span>
                <StatusMark row={row} />
                <RowIcon item={row.item} />
                <span className={styles.label}>
                  <Highlighted text={row.label} positions={highlights?.get(row.key)} />
                </span>
                {row.detail && (
                  <span className={styles.detail} title={row.detail}>
                    {row.detail}
                  </span>
                )}
              </div>
            );
          })}
        </div>
      </div>
      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          groups={menuGroups(menu.row)}
          onClose={() => setMenu(null)}
        />
      )}
    </>
  );
}

function indent(level: number): string {
  return `${(level - 1) * 14 + 4}px`;
}

/**
 * Typed access to the Rust backend's Tauri commands. All frontend→backend calls go
 * through this module so they are easy to find and to mock.
 */
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type WorkingDirSource = "default" | "config" | "env";

/** Mirrors `workspace::WorkspaceInfo` in the app crate. */
export type WorkspaceInfo = {
  /** Display form, home abbreviated as `~`. */
  workingDir: string;
  workingDirPath: string;
  workingDirSource: WorkingDirSource;
  configFile: string;
  problems: string[];
};

export type LogLevel = "error" | "warn" | "info" | "debug";

/** Mirrors `config::EditorConfig` (`[editor]` in config.toml). */
export type EditorSettings = { cursorAnimation: "smear" | "none"; bracketedPaste: boolean };

export function getEditorSettings(): Promise<EditorSettings> {
  return invoke<EditorSettings>("editor_settings");
}

export function getWorkspaceInfo(): Promise<WorkspaceInfo> {
  return invoke<WorkspaceInfo>("workspace_info");
}

export function logToBackend(level: LogLevel, message: string): Promise<void> {
  return invoke<void>("log_frontend", { level, message });
}

/** Mirrors `editor::EditorStatus` in the app crate. */
export type EditorStatus =
  | { state: "starting" }
  /** Still starting, but Neovim waits at a prompt (e.g. "-- More --" from the user's config). */
  | { state: "prompt" }
  | {
      state: "ready";
      version: string;
      nvimPath: string;
      cwd: string;
      /** `vim.g.querymoon` as read back from Neovim; null if it did not answer. */
      querymoonFlag: boolean | null;
    }
  | { state: "failed"; message: string }
  /** Neovim ended after it was running; `crashed` is false for a normal `:qa`. */
  | { state: "exited"; message: string; crashed: boolean };

export const EDITOR_STATUS_EVENT = "editor-status";

export function getEditorStatus(): Promise<EditorStatus> {
  return invoke<EditorStatus>("editor_status");
}

export function onEditorStatus(handler: (status: EditorStatus) => void): Promise<UnlistenFn> {
  return listen<EditorStatus>(EDITOR_STATUS_EVENT, (event) => handler(event.payload));
}

/** Consecutive cells of one row with the same highlight. Mirrors `grid::Run`. */
export type GridRun = {
  col: number;
  hl: number;
  /** One entry per cell; the right half of a double-width char is "". */
  cells: string[];
};

/** Full content of one row. Mirrors `grid::RowUpdate`. */
export type GridRow = { row: number; runs: GridRun[] };

/** An RGB color as 0xRRGGBB. */
export type Rgb = number;

/** Mirrors `style::DefaultColors`. */
export type DefaultColors = {
  foreground: Rgb | null;
  background: Rgb | null;
  special: Rgb | null;
};

export type Underline = "line" | "curl" | "double" | "dotted" | "dashed";

/** Mirrors `style::HlAttrs` (absent fields are unset / false). */
export type HlAttrs = {
  foreground?: Rgb;
  background?: Rgb;
  special?: Rgb;
  reverse?: boolean;
  bold?: boolean;
  italic?: boolean;
  strikethrough?: boolean;
  underline?: Underline;
};

export type CursorShape = "block" | "horizontal" | "vertical";

/** Mirrors `grid::Cursor`. */
export type GridCursor = {
  row: number;
  col: number;
  shape: CursorShape;
  /** Size of horizontal/vertical cursors in percent of the cell. */
  cellPercentage: number;
  /** Highlight id for the cursor; 0 inverts the cell. */
  attrId: number;
  visible: boolean;
  /** Blink timing of the current mode; null: the cursor does not blink. */
  blink: CursorBlink | null;
};

/** `guicursor` blink timing in milliseconds. Mirrors `style::CursorBlink`. */
export type CursorBlink = { wait: number; on: number; off: number };

/** One update of the editor grid. Mirrors `grid::Frame`. */
export type GridFrame = {
  width: number;
  height: number;
  /** Resized or snapshot: rows not included are blank. */
  reset: boolean;
  rows: GridRow[];
  cursor: GridCursor;
  /** Present when the default colors changed. */
  defaultColors: DefaultColors | null;
  /** Added or changed highlight definitions. */
  highlights: { id: number; attrs: HlAttrs }[];
  /** Present when `guifont` / `linespace` changed. */
  font: FontSettings | null;
};

/** Mirrors `style::FontSettings`. */
export type FontSettings = {
  /** Families in preference order; empty means the app default. */
  families: string[];
  /** Size in points, if set in `guifont`. */
  size: number | null;
  /** Extra pixels between lines. */
  linespace: number;
};

/** A mouse event for `nvim_input_mouse`. Mirrors `editor::MouseInput`. */
export type MouseInput = {
  button: "left" | "right" | "middle" | "wheel";
  action: "press" | "drag" | "release" | "up" | "down" | "left" | "right";
  /** Modifier letters, e.g. "CS" for Ctrl+Shift. */
  modifier: string;
  row: number;
  col: number;
};

/** Attaches the grid renderer: receives a snapshot first, then every frame. */
export function attachEditor(onFrame: (frame: GridFrame) => void): Promise<void> {
  const channel = new Channel<GridFrame>();
  channel.onmessage = onFrame;
  return invoke<void>("editor_attach", { onFrame: channel });
}

/** Sends keys in Neovim notation (e.g. `<C-w>`). */
export function sendEditorInput(keys: string): Promise<void> {
  return invoke<void>("editor_input", { keys });
}

/** Asks Neovim to resize its grid (in cells). */
export function resizeEditor(width: number, height: number): Promise<void> {
  return invoke<void>("editor_resize", { width, height });
}

/** Where pasted text comes from: the clipboard, or (Linux) the primary selection. */
export type PasteSource = "clipboard" | "primary";

/** Pastes the clipboard or primary selection into Neovim (bracketed paste). */
export function pasteIntoEditor(source: PasteSource): Promise<void> {
  return invoke<void>("editor_paste", { source });
}

/** Sends a mouse event to Neovim. */
export function sendEditorMouse(event: MouseInput): Promise<void> {
  return invoke<void>("editor_mouse", { event });
}

/** Installed fonts with Nerd Font icons, to append to the editor's font list. */
export function getFontFallbacks(): Promise<string[]> {
  return invoke<string[]>("editor_font_fallbacks");
}

/** Restarts the embedded Neovim. */
export function restartEditor(): Promise<void> {
  return invoke<void>("editor_restart");
}

// ---- Connections -------------------------------------------------------------

/** Mirrors `connections::ConnectionStatus`. */
export type ConnectionStatus =
  { state: "disconnected" } | { state: "connected" } | { state: "failed"; message: string };

/** Mirrors `connections::ConnectionSummary`. */
export type ConnectionSummary = {
  id: string;
  label: string;
  engine: "postgres" | "mysql" | "sqlite" | null;
  configError: string | null;
  status: ConnectionStatus;
};

export type RelationKind = "table" | "view";

/** A tree node whose children can be requested. Mirrors `connections::NodeRef`. */
export type NodeRef =
  | { kind: "connection"; connectionId: string }
  | { kind: "sqlFolder"; connectionId: string }
  | { kind: "database"; connectionId: string; database: string }
  | { kind: "schema"; connectionId: string; schema: string }
  | { kind: "group"; connectionId: string; schema: string; relationKind: RelationKind }
  | {
      kind: "relation";
      connectionId: string;
      schema: string;
      relation: string;
      /** Tables get a Constraints folder. */
      relationKind: RelationKind;
      indexable: boolean;
    }
  | { kind: "folder"; connectionId: string; schema: string; relation: string; folder: FolderKind };

/** Mirrors `connections::FolderKind`: a folder under a relation. */
export type FolderKind = "columns" | "indexes" | "constraints";

/** Mirrors `driver::ConstraintKind`. */
export type ConstraintKind = "primaryKey" | "foreignKey" | "unique" | "check" | "exclusion";

/** Mirrors `driver::Constraint` (NOT NULL is shown on columns, not here). */
export type ConstraintInfo = {
  /** Null where the engine reports none (SQLite, except named checks). */
  name: string | null;
  constraintKind: ConstraintKind;
  /** Constrained columns; empty for checks. */
  columns: string[];
  references: ForeignKeyTarget | null;
  /** Check: the parenthesized condition; exclusion: `USING <method> (...)`. */
  definition: string | null;
};

/** Mirrors `driver::ForeignKeyTarget`. */
export type ForeignKeyTarget = {
  /** Null when it is the constrained table's own schema. */
  schema: string | null;
  table: string;
  /** Empty when implicit (SQLite: the primary key). */
  columns: string[];
  /** Lower case; null for the default (no action). */
  onDelete: string | null;
  onUpdate: string | null;
};

/** Mirrors `driver::Index`. */
export type IndexInfo = {
  name: string;
  /** Key columns; expressions as text (PostgreSQL) or `<expression>` (SQLite). */
  columns: string[];
  unique: boolean;
  primaryKey: boolean;
  /** Backs a constraint (or is a SQLite automatic index). */
  constraint: boolean;
  /** Access method (`btree`, `gin`, ...); null on SQLite. */
  method: string | null;
  partial: boolean;
  predicate: string | null;
};

/** A child node in the tree. Mirrors `connections::TreeNode`. */
export type TreeNode =
  | { kind: "sqlFolder"; connectionId: string; count: number }
  | { kind: "sqlFile"; connectionId: string; name: string; path: string }
  /** A database of a PostgreSQL server; only the active one expands (to its schemas). */
  | { kind: "database"; connectionId: string; name: string; active: boolean }
  | { kind: "schema"; connectionId: string; name: string; isDefault: boolean }
  | {
      kind: "group";
      connectionId: string;
      schema: string;
      relationKind: RelationKind;
      count: number;
    }
  | {
      kind: "relation";
      connectionId: string;
      schema: string;
      name: string;
      relationKind: RelationKind;
      /** Tables and materialized views: has an Indexes folder. */
      indexable: boolean;
    }
  | { kind: "folder"; connectionId: string; schema: string; relation: string; folder: FolderKind }
  | {
      kind: "column";
      name: string;
      dataType: string;
      nullable: boolean;
      primaryKey: boolean;
      /** Part of a foreign key. */
      foreignKey: boolean;
    }
  | ({ kind: "index" } & IndexInfo)
  | ({ kind: "constraint" } & ConstraintInfo)
  | { kind: "message"; text: string; error: boolean };

export type SslMode = "disable" | "prefer" | "require";

/** Mirrors `config::PasswordSource`. */
export type PasswordSource =
  { kind: "keyring" } | { kind: "none" } | { kind: "prompt" } | { kind: "env"; var: string };

/** Mirrors `config::Engine`. */
export type EngineConfig =
  | {
      engine: "postgres";
      host: string;
      port: number;
      database: string;
      user: string;
      sslMode: SslMode;
      password: PasswordSource;
    }
  | {
      engine: "mysql";
      host: string;
      port: number;
      /** The default database; a MySQL connection sees all databases it may. */
      database: string | null;
      user: string;
      sslMode: SslMode;
      password: PasswordSource;
    }
  | { engine: "sqlite"; path: string };

/** Mirrors `config::ConnectionConfig`. */
export type ConnectionConfig = { name: string | null; engine: EngineConfig };

/** Mirrors `connections::ConnectionDetails`. */
export type ConnectionDetails = {
  id: string;
  config: ConnectionConfig;
  hasStoredPassword: boolean;
};

/** Mirrors `connections::PasswordChange`. */
export type PasswordChange =
  | { action: "keep" }
  | { action: "set"; value: string }
  | { action: "clear" }
  | { action: "remember"; value: string };

export const CONNECTIONS_CHANGED_EVENT = "connections-changed";

export function listConnections(): Promise<ConnectionSummary[]> {
  return invoke<ConnectionSummary[]>("connections_list");
}

export function connectionChildren(node: NodeRef): Promise<TreeNode[]> {
  return invoke<TreeNode[]>("connection_children", { node });
}

export function connectConnection(id: string): Promise<void> {
  return invoke<void>("connection_connect", { id });
}

export function disconnectConnection(id: string): Promise<void> {
  return invoke<void>("connection_disconnect", { id });
}

export function connectionDetails(id: string): Promise<ConnectionDetails> {
  return invoke<ConnectionDetails>("connection_details", { id });
}

export function saveConnection(
  id: string,
  create: boolean,
  config: ConnectionConfig,
  password: PasswordChange,
): Promise<void> {
  return invoke<void>("connection_save", { id, create, config, password });
}

export function deleteConnection(id: string): Promise<void> {
  return invoke<void>("connection_delete", { id });
}

/** Tests a (possibly unsaved) config; resolves to the server version. */
export function testConnection(
  id: string,
  config: ConnectionConfig,
  password: string | null,
): Promise<string> {
  return invoke<string>("connection_test", { id, config, password });
}

/** Asks for a SQLite database file; `null` if the dialog was cancelled. */
export function pickSqliteFile(): Promise<string | null> {
  return invoke<string | null>("pick_sqlite_file");
}

export function onConnectionsChanged(handler: () => void): Promise<UnlistenFn> {
  return listen<null>(CONNECTIONS_CHANGED_EVENT, () => handler());
}

// ---- Password prompts -----------------------------------------------------------

/** Mirrors `passwords::PasswordRequest`. */
export type PasswordRequest = {
  requestId: number;
  connectionId: string;
  label: string;
  /** Who connects where, e.g. `me@db.example.com:5432/app`. */
  target: string;
  /** The previous password was rejected. */
  wrong: boolean;
  /** Whether "Save in keychain" is offered, and whether it starts ticked. */
  canSave: boolean;
  save: boolean;
};

/** Mirrors `connections::PasswordAnswer`. */
export type PasswordAnswer = { password: string; save: boolean };

export const PASSWORD_REQUEST_EVENT = "password-request";

export function onPasswordRequest(
  handler: (request: PasswordRequest) => void,
): Promise<UnlistenFn> {
  return listen<PasswordRequest>(PASSWORD_REQUEST_EVENT, (event) => handler(event.payload));
}

/** Requests asked before the frontend listened (e.g. after a reload). */
export function pendingPasswordRequests(): Promise<PasswordRequest[]> {
  return invoke<PasswordRequest[]>("password_requests");
}

/** Answers a request; `null` cancels it (the waiting action fails). */
export function answerPassword(requestId: number, answer: PasswordAnswer | null): Promise<void> {
  return invoke<void>("password_answer", { requestId, answer });
}

// ---- Files & active buffer ------------------------------------------------------

/** Mirrors `editor::ActiveBuffer`. */
export type ActiveBuffer = { path: string | null; connectionId: string | null };

export const ACTIVE_BUFFER_EVENT = "editor-active-buffer";

export function getActiveBuffer(): Promise<ActiveBuffer> {
  return invoke<ActiveBuffer>("editor_active_buffer");
}

export function onActiveBuffer(handler: (buffer: ActiveBuffer) => void): Promise<UnlistenFn> {
  return listen<ActiveBuffer>(ACTIVE_BUFFER_EVENT, (event) => handler(event.payload));
}

/** Opens a file of the working directory in Neovim. */
export function openFile(path: string): Promise<void> {
  return invoke<void>("editor_open_file", { path });
}

/** Creates an empty SQL file for a connection; resolves to its path. */
export function newSqlFile(id: string, name: string): Promise<string> {
  return invoke<string>("connection_new_sql_file", { id, name });
}

/** Renames a SQL file of a connection (its buffer follows); resolves to the new path. */
export function renameSqlFile(id: string, name: string, newName: string): Promise<string> {
  return invoke<string>("sql_file_rename", { id, name, newName });
}

/** Copies a SQL file of a connection to a new file; resolves to its path. */
export function duplicateSqlFile(id: string, name: string, newName: string): Promise<string> {
  return invoke<string>("sql_file_duplicate", { id, name, newName });
}

/** Whether a SQL file of a connection is open in the editor with unsaved changes. */
export function sqlFileModified(id: string, name: string): Promise<boolean> {
  return invoke<boolean>("sql_file_modified", { id, name });
}

/** Deletes a SQL file of a connection permanently (its buffer is wiped). */
export function deleteSqlFile(id: string, name: string): Promise<void> {
  return invoke<void>("sql_file_delete", { id, name });
}

// ---- Query results --------------------------------------------------------------

/** Mirrors `driver::ColumnKind`. */
export type ColumnKind = "number" | "bool" | "text" | "json" | "binary" | "temporal";

/** Mirrors `driver::ResultColumn`. */
export type ResultColumn = { name: string; dataType: string; kind: ColumnKind };

/** A cell as the database formats it; `null` is SQL NULL. */
export type Cell = string | null;

/**
 * Mirrors `driver::Page`. `rowsDropped`: rows a data-modifying statement
 * returned beyond the kept ones (it ran to completion; they were not kept).
 */
export type Page = { rows: Cell[][]; more: boolean; rowsDropped?: number };

/** Mirrors `driver::Outcome`. */
export type Outcome =
  | { type: "rows"; columns: ResultColumn[]; page: Page }
  | { type: "done"; command: string; rowsAffected: number | null };

/** Mirrors `execution::StatementResult`. */
export type StatementResult =
  | { type: "ok"; outcome: Outcome; resultId: number | null }
  | { type: "error"; message: string }
  | { type: "cancelled" };

/** Mirrors `execution::RunStatus`. */
export type RunStatus = "completed" | "failed" | "cancelled";

/** Mirrors `execution::QueryEvent`. */
export type QueryEvent =
  | {
      type: "runStarted";
      runId: number;
      path: string | null;
      connectionId: string;
      statements: string[];
      /** Per statement: it only reads, so sorting and export may run it again. */
      readOnly: boolean[];
    }
  | { type: "statementStarted"; runId: number; index: number }
  | {
      type: "statementFinished";
      runId: number;
      index: number;
      elapsedMs: number;
      result: StatementResult;
    }
  | { type: "runFinished"; runId: number; status: RunStatus }
  | { type: "runRejected"; path: string | null; connectionId: string; message: string }
  | { type: "resultClosed"; connectionId: string; resultId: number; message: string }
  | { type: "editsApplied"; runId: number; index: number; message: string }
  | {
      type: "editsFailed";
      runId: number;
      index: number;
      /** The loaded row that conflicted or failed, if one did. */
      row: number | null;
      message: string;
    }
  | { type: "editsAborted"; runId: number; index: number };

export const QUERY_EVENT = "query-event";

export function onQueryEvent(handler: (event: QueryEvent) => void): Promise<UnlistenFn> {
  return listen<QueryEvent>(QUERY_EVENT, (event) => handler(event.payload));
}

/** Fetches the next page of an open result. */
export function fetchResultPage(connectionId: string, resultId: number): Promise<Page> {
  return invoke<Page>("result_fetch", { connectionId, resultId });
}

/** Mirrors `execution::SingleResult`. */
export type SingleResult = { outcome: Outcome; resultId: number | null; elapsedMs: number };

/**
 * Re-runs statement `index` of run `runId` sorted by a column (0-based);
 * `column: null` runs it unsorted. The backend holds the statement's SQL.
 */
export function sortResult(
  runId: number,
  index: number,
  column: number | null,
  descending: boolean,
): Promise<SingleResult> {
  return invoke<SingleResult>("result_sort", { runId, index, column, descending });
}

/** Mirrors `editing::Editability`. */
export type Editability =
  | {
      type: "editable";
      /** The table rows are written back to, e.g. `public.users`. */
      table: string;
      /** Per column: why it cannot be edited (`null`: it can). */
      locked: (string | null)[];
    }
  | { type: "readOnly"; reason: string };

/** Mirrors `editing::RowEdit`: new values for cells of one loaded row. */
export type RowEdit = {
  row: number;
  /** The row as loaded. */
  original: Cell[];
  changes: { column: number; value: Cell }[];
};

/** Whether the result of statement `index` of run `runId` can be edited. */
export function resultEditability(runId: number, index: number): Promise<Editability> {
  return invoke<Editability>("result_editability", { runId, index });
}

/**
 * Shows the statements that save edited cells in Neovim, where they are applied
 * or aborted; the outcome arrives as an `edits*` query event.
 */
export function previewEdits(runId: number, index: number, edits: RowEdit[]): Promise<void> {
  return invoke<void>("result_preview_edits", { runId, index, edits });
}

/** Drops the edits of a result waiting in Neovim's preview and closes it. */
export function abortEdits(runId: number, index: number): Promise<void> {
  return invoke<void>("result_abort_edits", { runId, index });
}

/** Mirrors `export::Format`. */
export type ExportFormat = "csv" | "tsv" | "json";

/** Mirrors `result_settings::ResultSettings`. */
export type ResultSettings = { copyFormat: ExportFormat; header: boolean };

export function getResultSettings(): Promise<ResultSettings> {
  return invoke<ResultSettings>("result_settings");
}

export function setResultSettings(change: {
  copyFormat?: ExportFormat;
  header?: boolean;
}): Promise<ResultSettings> {
  return invoke<ResultSettings>("result_settings_set", {
    copyFormat: change.copyFormat ?? null,
    header: change.header ?? null,
  });
}

/** Copies rows to the clipboard in a format (formatted by the backend). */
export function copyRows(
  format: ExportFormat,
  header: boolean,
  columns: ResultColumn[],
  rows: Cell[][],
): Promise<void> {
  return invoke<void>("copy_rows", { format, header, columns, rows });
}

/** Copies plain text to the clipboard. */
export function copyText(text: string): Promise<void> {
  return invoke<void>("copy_text", { text });
}

/** Mirrors `export::ExportSummary`. */
export type ExportSummary = { rows: number; elapsedMs: number; path: string };

/**
 * Asks where to save, then exports the result of statement `index` of run `runId`
 * (re-run with its current sort, streamed); `null` when the save dialog was
 * cancelled.
 */
export function exportResult(
  request: {
    runId: number;
    index: number;
    format: ExportFormat;
    header: boolean;
    name: string;
    exportId: number;
  },
  onProgress: (rows: number) => void,
): Promise<ExportSummary | null> {
  const channel = new Channel<number>();
  channel.onmessage = onProgress;
  return invoke<ExportSummary | null>("result_export", { ...request, onProgress: channel });
}

export function cancelExport(exportId: number): Promise<void> {
  return invoke<void>("export_cancel", { exportId });
}

/** Cancels the query running on a connection. */
export function cancelQuery(connectionId: string): Promise<void> {
  return invoke<void>("query_cancel", { connectionId });
}

// ---- Sessions & transactions -----------------------------------------------------

/**
 * Mirrors `driver::TransactionState`, as the database reports it. `lost`: the
 * connection was lost with the transaction open (the server rolled it back);
 * nothing runs until it is rolled back here too.
 */
export type TransactionState = "idle" | "active" | "failed" | "lost";

/**
 * Mirrors `execution::SessionState`: what the connection header shows about a
 * connection's session.
 */
export type SessionState = {
  connectionId: string;
  /** The connection's name (its id when it has none). */
  label: string;
  /** The database the session uses (PostgreSQL; switched to in the tree or configured); null for SQLite. */
  database: string | null;
  /** Off: a run opens a transaction first, which stays open until commit/rollback. */
  autoCommit: boolean;
  transaction: TransactionState;
};

/** Mirrors `execution::TransactionEnd`. */
export type TransactionEnd = "commit" | "rollback";

export const SESSION_STATE_EVENT = "session-state";
/** Sent when the app is asked to quit while transactions are open. */
export const QUIT_TRANSACTIONS_EVENT = "quit-open-transactions";

/** The session state of a connection (does not connect). */
export function getSessionState(connectionId: string): Promise<SessionState> {
  return invoke<SessionState>("session_state", { connectionId });
}

export function setAutoCommit(connectionId: string, enabled: boolean): Promise<SessionState> {
  return invoke<SessionState>("session_set_auto_commit", { connectionId, enabled });
}

/** Commits or rolls back the transaction of a connection's session. */
export function endTransaction(connectionId: string, end: TransactionEnd): Promise<SessionState> {
  return invoke<SessionState>("transaction_end", { connectionId, end });
}

export function onSessionState(handler: (state: SessionState) => void): Promise<UnlistenFn> {
  return listen<SessionState>(SESSION_STATE_EVENT, (event) => handler(event.payload));
}

/** The app was asked to quit; these sessions have an open or failed transaction. */
export function onQuitWithTransactions(
  handler: (sessions: SessionState[]) => void,
): Promise<UnlistenFn> {
  return listen<SessionState[]>(QUIT_TRANSACTIONS_EVENT, (event) => handler(event.payload));
}

/** Quits the app (Neovim saves first, as for any close). */
export function quitApp(): Promise<void> {
  return invoke<void>("app_quit");
}

// ---- Schema catalog & reveal ----------------------------------------------------

/** Forgets a connection's schema catalog (completion and hover reload it). */
export function refreshCatalog(connectionId: string): Promise<void> {
  return invoke<void>("catalog_refresh", { connectionId });
}

/** Mirrors `search::CatalogOutline`: what the tree's search looks through in a connection. */
export type CatalogOutline = {
  /** The active database (PostgreSQL), the tree level above the schemas. */
  database: string | null;
  schemas: { name: string; relations: { name: string; kind: RelationKind }[] }[];
};

/** A connected connection's schemas, tables and views; null when it is not connected. */
export function catalogOutline(connectionId: string): Promise<CatalogOutline | null> {
  return invoke<CatalogOutline | null>("catalog_outline", { connectionId });
}

/** Mirrors `execution::RevealTarget`: a table or view to show in the tree. */
export type RevealTarget = {
  connectionId: string;
  /** The connection's active database (PostgreSQL), the tree level above the schemas. */
  database: string | null;
  schema: string;
  relation: string;
  kind: RelationKind;
};

export const TREE_REVEAL_EVENT = "tree-reveal";

export function onTreeReveal(handler: (target: RevealTarget) => void): Promise<UnlistenFn> {
  return listen<RevealTarget>(TREE_REVEAL_EVENT, (event) => handler(event.payload));
}

// ---- Theme ----------------------------------------------------------------------

/** Mirrors `theme::Theme`: CSS colors per token; `scheme` is null until Neovim reported. */
export type Theme = { scheme: "light" | "dark" | null; tokens: Record<string, string> };

export const THEME_EVENT = "theme";

export function getTheme(): Promise<Theme> {
  return invoke<Theme>("theme_current");
}

export function onTheme(handler: (theme: Theme) => void): Promise<UnlistenFn> {
  return listen<Theme>(THEME_EVENT, (event) => handler(event.payload));
}

/**
 * Switches a PostgreSQL connection to another database of its server until the
 * app restarts (the session reconnects; `connection.toml` is unchanged).
 */
export function switchDatabase(id: string, database: string): Promise<void> {
  return invoke<void>("connection_switch_database", { id, database });
}

/** Sets (or clears, with `null`) a connection's default schema (MySQL: default database). */

export function setDefaultSchema(id: string, schema: string | null): Promise<void> {
  return invoke<void>("connection_set_default_schema", { id, schema });
}

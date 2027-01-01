/**
 * Typed access to the Rust backend's Tauri commands. All frontend→backend calls go
 * through this module so they are easy to find and to mock.
 */
import { Channel, invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ActiveBuffer,
  CatalogOutline,
  ColumnKind,
  CommandName,
  ConnectionConfig,
  ConnectionDetails,
  ConnectionStatus,
  ConnectionSummary,
  Constraint as ConstraintInfo,
  ConstraintKind,
  CursorBlink,
  CursorShape,
  DdlObject,
  DefaultColors,
  Editability,
  EditorConfig as EditorSettings,
  EditorStatus,
  Engine as EngineConfig,
  ExecutionPlan,
  Format as ExportFormat,
  ExportSummary,
  FolderKind,
  FontSettings,
  ForeignKeyTarget,
  Cursor as GridCursor,
  Frame as GridFrame,
  RowUpdate as GridRow,
  Run as GridRun,
  GroupKind,
  HlAttrs,
  Index as IndexInfo,
  LoadedSettings,
  LogCounts,
  FrontendLogLevel as LogLevel,
  MouseInput,
  NodeRef,
  Outcome,
  Page,
  PaneShortcuts,
  PasswordAnswer,
  PasswordChange,
  PasswordCommand,
  PasswordCommandEvent,
  PasswordRequest,
  PasswordSource,
  PasteFile,
  PastePlan,
  PasteSource,
  PlanNode,
  QueryEvent,
  RelationKind,
  ResultColumn,
  ResultSettings,
  RevealTarget,
  Routine as RoutineInfo,
  RowEdit,
  RunStatus,
  SaveOutcome,
  Sequence as SequenceInfo,
  SessionState,
  Setting,
  SettingChange,
  SettingName,
  SettingValue,
  SingleResult,
  SslMode,
  StatementResult,
  Theme,
  TransactionEnd,
  TransactionState,
  TreeNode,
  TreeState,
  Trigger as TriggerInfo,
  Underline,
  UnfilteredWrites,
  WorkingDirSource,
  WorkspaceInfo,
} from "./generated/bindings";

const invoke: <T>(name: CommandName, args?: Record<string, unknown>) => Promise<T> = tauriInvoke;

// The types the backend exchanges, generated from the Rust types (`just bindings`).
export type {
  ActiveBuffer,
  CatalogOutline,
  ColumnKind,
  ConnectionConfig,
  ConnectionDetails,
  ConnectionStatus,
  ConnectionSummary,
  ConstraintInfo,
  ConstraintKind,
  CursorBlink,
  CursorShape,
  DdlObject,
  DefaultColors,
  Editability,
  EditorSettings,
  EditorStatus,
  EngineConfig,
  ExecutionPlan,
  ExportFormat,
  ExportSummary,
  FolderKind,
  FontSettings,
  ForeignKeyTarget,
  GridCursor,
  GridFrame,
  GridRow,
  GridRun,
  GroupKind,
  HlAttrs,
  IndexInfo,
  LoadedSettings,
  LogCounts,
  LogLevel,
  MouseInput,
  NodeRef,
  Outcome,
  Page,
  PaneShortcuts,
  PasswordAnswer,
  PasswordChange,
  PasswordCommand,
  PasswordCommandEvent,
  PasswordRequest,
  PasswordSource,
  PasteFile,
  PastePlan,
  PasteSource,
  PlanNode,
  QueryEvent,
  RelationKind,
  ResultColumn,
  ResultSettings,
  RevealTarget,
  RoutineInfo,
  RowEdit,
  RunStatus,
  SaveOutcome,
  SequenceInfo,
  SessionState,
  Setting,
  SettingChange,
  SettingName,
  SettingValue,
  SingleResult,
  SslMode,
  StatementResult,
  Theme,
  TransactionEnd,
  TransactionState,
  TreeNode,
  TreeState,
  TriggerInfo,
  Underline,
  UnfilteredWrites,
  WorkingDirSource,
  WorkspaceInfo,
};

export function getEditorSettings(): Promise<EditorSettings> {
  return invoke<EditorSettings>("editor_settings");
}

export function getWorkspaceInfo(): Promise<WorkspaceInfo> {
  return invoke<WorkspaceInfo>("workspace_info");
}

export function logToBackend(level: LogLevel, message: string): Promise<void> {
  return invoke<void>("log_frontend", { level, message });
}

export const EDITOR_STATUS_EVENT = "editor-status";

export function getEditorStatus(): Promise<EditorStatus> {
  return invoke<EditorStatus>("editor_status");
}

export function onEditorStatus(handler: (status: EditorStatus) => void): Promise<UnlistenFn> {
  return listen<EditorStatus>(EDITOR_STATUS_EVENT, (event) => handler(event.payload));
}

/** An RGB color as 0xRRGGBB. */
export type Rgb = number;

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

export const CONNECTIONS_CHANGED_EVENT = "connections-changed";

export function listConnections(): Promise<ConnectionSummary[]> {
  return invoke<ConnectionSummary[]>("connections_list");
}

export function connectionChildren(node: NodeRef): Promise<TreeNode[]> {
  return invoke<TreeNode[]>("connection_children", { node });
}

/** Children of a connection after files changed: never asks for a password or runs a command. */
export function reloadConnectionChildren(id: string): Promise<TreeNode[]> {
  return invoke<TreeNode[]>("connection_reload_children", { id });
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

export const PASSWORD_COMMAND_EVENT = "password-command";

export function onPasswordCommand(
  handler: (event: PasswordCommandEvent) => void,
): Promise<UnlistenFn> {
  return listen<PasswordCommandEvent>(PASSWORD_COMMAND_EVENT, (event) => handler(event.payload));
}

/** Password commands started before the frontend listened (e.g. after a reload). */
export function runningPasswordCommands(): Promise<PasswordCommand[]> {
  return invoke<PasswordCommand[]>("password_commands");
}

export function approvePasswordCommand(runId: number): Promise<void> {
  return invoke<void>("password_command_approve", { runId });
}

/** Ends a password command; the actions waiting for it fail. */
export function cancelPasswordCommand(runId: number): Promise<void> {
  return invoke<void>("password_command_cancel", { runId });
}

// ---- Files & active buffer ------------------------------------------------------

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

/** Puts a SQL file of a connection on the system clipboard as a file; `cut`: pasting moves it. */
export function copySqlFile(id: string, name: string, cut: boolean): Promise<void> {
  return invoke<void>("sql_file_copy", { id, name, cut });
}

/** What pasting the clipboard's files into a connection's SQL files does. */
export function sqlFilesPastePlan(id: string): Promise<PastePlan> {
  return invoke<PastePlan>("sql_files_paste_plan", { id });
}

/**
 * Pastes a file from the paste plan into a connection as `newName`: moved if it is
 * the file cut in the tree (its buffer follows), else copied. Resolves to the new path.
 */
export function pasteSqlFile(id: string, source: string, newName: string): Promise<string> {
  return invoke<string>("sql_file_paste", { id, source, newName });
}

/** Copies a database object's name to the clipboard, quoted as the connection's dialect needs. */
export function copyObjectName(id: string, name: string): Promise<void> {
  return invoke<void>("tree_copy_name", { id, name });
}

/** Whether a SQL file of a connection is open in the editor with unsaved changes. */
export function sqlFileModified(id: string, name: string): Promise<boolean> {
  return invoke<boolean>("sql_file_modified", { id, name });
}

/** Deletes a SQL file of a connection permanently (its buffer is wiped). */
export function deleteSqlFile(id: string, name: string): Promise<void> {
  return invoke<void>("sql_file_delete", { id, name });
}

// ---- DDL of tree objects ----------------------------------------------------------

/** Shows the DDL of an object of connection `id` in a floating window in Neovim. */
export function showDdl(id: string, object: DdlObject): Promise<void> {
  return invoke<void>("ddl_show", { id, object });
}

/** Copies the DDL of an object to the clipboard. */
export function copyDdl(id: string, object: DdlObject): Promise<void> {
  return invoke<void>("ddl_copy", { id, object });
}

/** Writes the DDL of an object to a new SQL file of its connection; resolves to its path. */
export function newDdlFile(id: string, object: DdlObject, name: string): Promise<string> {
  return invoke<string>("ddl_new_file", { id, object, name });
}

/**
 * Appends the DDL of an object to a SQL file (its buffer, when Neovim has it
 * loaded); resolves to the file's path.
 */
export function appendDdl(id: string, object: DdlObject, name: string): Promise<string> {
  return invoke<string>("ddl_append", { id, object, name });
}

// ---- Query results --------------------------------------------------------------

/** A cell as the database formats it; `null` is SQL NULL. */
export type Cell = string | null;

export const QUERY_EVENT = "query-event";

export function onQueryEvent(handler: (event: QueryEvent) => void): Promise<UnlistenFn> {
  return listen<QueryEvent>(QUERY_EVENT, (event) => handler(event.payload));
}

/** Fetches the next page of an open result. */
export function fetchResultPage(connectionId: string, resultId: number): Promise<Page> {
  return invoke<Page>("result_fetch", { connectionId, resultId });
}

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

/** Whether the result of statement `index` of run `runId` can be edited. */
export function resultEditability(runId: number, index: number): Promise<Editability> {
  return invoke<Editability>("result_editability", { runId, index });
}

/** Prepares the statements that save edited cells; returns the id of their review. */
export function prepareEdits(runId: number, index: number, edits: RowEdit[]): Promise<number> {
  return invoke<number>("result_prepare_edits", { runId, index, edits });
}

/**
 * Shows prepared edits in Neovim, where they are applied or aborted; the outcome
 * arrives as an `edits*` query event with their id.
 */
export function showEdits(id: number): Promise<void> {
  return invoke<void>("result_show_edits", { id });
}

/** Drops edits that wait to be applied and closes their preview in Neovim. */
export function abortEdits(id: number): Promise<void> {
  return invoke<void>("result_abort_edits", { id });
}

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

/** The connection tree's remembered expanded and selected nodes. */
export function getTreeState(): Promise<TreeState> {
  return invoke<TreeState>("tree_state");
}

/** Remembers the connection tree's expanded and selected nodes. */
export function saveTreeState(state: TreeState): Promise<void> {
  return invoke<void>("tree_state_save", { state });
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

/** A connected connection's schemas, tables and views; null when it is not connected. */
export function catalogOutline(connectionId: string): Promise<CatalogOutline | null> {
  return invoke<CatalogOutline | null>("catalog_outline", { connectionId });
}

export const TREE_REVEAL_EVENT = "tree-reveal";

export function onTreeReveal(handler: (target: RevealTarget) => void): Promise<UnlistenFn> {
  return listen<RevealTarget>(TREE_REVEAL_EVENT, (event) => handler(event.payload));
}

// ---- Theme ----------------------------------------------------------------------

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

/** The settings in `config.toml` as the file is now. */
export function loadSettings(): Promise<LoadedSettings> {
  return invoke<LoadedSettings>("settings_load");
}

/** Writes changed settings unless the file no longer has the `loaded` text. */
export function saveSettings(
  loaded: string | null,
  changes: SettingChange[],
): Promise<SaveOutcome> {
  return invoke<SaveOutcome>("settings_save", { loaded, changes });
}

/** Opens `config.toml` in Neovim. */
export function openSettingsFile(): Promise<void> {
  return invoke<void>("settings_open_file");
}

/** `:QuerymoonSettings` was run. */
export function onOpenSettings(handler: () => void): Promise<UnlistenFn> {
  return listen<null>("settings-open", () => handler());
}

export function getLogCounts(): Promise<LogCounts> {
  return invoke<LogCounts>("log_counts");
}

export function onLogCounts(handler: (counts: LogCounts) => void): Promise<UnlistenFn> {
  return listen<LogCounts>("log-counts", (event) => handler(event.payload));
}

export function openLog(): Promise<void> {
  return invoke<void>("log_open");
}

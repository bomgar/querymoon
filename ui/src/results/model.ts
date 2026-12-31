import type {
  Cell,
  Editability,
  ExecutionPlan,
  Page,
  QueryEvent,
  ResultColumn,
  RowEdit,
  RunStatus,
  SingleResult,
  StatementResult,
} from "../backend";

/** How a result is sorted: by a column of the query (0-based). */
export type SortOrder = { column: number; descending: boolean };

/** The next sort when a column header is clicked: ascending → descending → none. */
export function nextSort(current: SortOrder | null, column: number): SortOrder | null {
  if (current?.column !== column) {
    return { column, descending: false };
  }
  return current.descending ? null : { column, descending: true };
}

/**
 * Where the edits of a result are on their way to the database (decision
 * record 0055). The panel owns the changes; from `reviewing` on the backend owns
 * the statements made from them, under `id`. Every way out of a review leads
 * back to `editing`, and only success drops the changes:
 *
 *     editing → preparing → reviewing → applying → refreshing → editing
 *
 * Answers and events that name another request or id than the phase are stale
 * and change nothing.
 */
export type EditPhase =
  /** Cells can be changed. */
  | { type: "editing" }
  /** The backend writes the statements; nothing is shown yet. */
  | { type: "preparing"; request: number }
  /** They are shown in Neovim, to apply or abort. */
  | { type: "reviewing"; id: number }
  /** They run; too late to cancel. */
  | { type: "applying"; id: number }
  /**
   * They are saved (unless `committed`, in the open transaction); the statement
   * runs again to show what was stored.
   */
  | { type: "refreshing"; committed: boolean };

/** Editing a result's cells (decision record 0032). */
export type EditState = {
  /** Whether cells can be edited; `null` until the backend has answered. */
  editability: Editability | null;
  /** New values by loaded row, then column. */
  changes: Record<number, Record<number, Cell>>;
  /** The grid is locked unless this is `editing`. */
  phase: EditPhase;
  /** The loaded row that conflicted or failed when saving. */
  failedRow: number | null;
  /** How saving went, or why it did not start. */
  message: string | null;
};

export const NO_EDITS: EditState = {
  editability: null,
  changes: {},
  phase: { type: "editing" },
  failedRow: null,
  message: null,
};

/** The changes are with the backend: being prepared, reviewed or applied. */
export function isSaving(edit: EditState): boolean {
  return ["preparing", "reviewing", "applying"].includes(edit.phase.type);
}

/** The backend's edits `id` are the ones this result waits for. */
function awaits({ phase }: EditState, id: number): boolean {
  return (phase.type === "reviewing" || phase.type === "applying") && phase.id === id;
}

/** Longest value the grid shows uncut (`MAX_CELL_CHARS` in the backend). */
export const MAX_CELL_CHARS = 10_000;

/** A value cut for the grid: it cannot be edited. */
export function isClipped(cell: Cell): boolean {
  return cell?.endsWith("…") === true && [...cell].length === MAX_CELL_CHARS + 1;
}

/** How many cells have unsaved new values. */
export function changedCells(edit: EditState): number {
  return Object.values(edit.changes).reduce((n, row) => n + Object.keys(row).length, 0);
}

/** The new value of a cell, if it was edited. */
export function changedValue(edit: EditState, row: number, column: number): Cell | undefined {
  return edit.changes[row]?.[column];
}

/** A loaded row as the grid shows it: edited cells with their new values. */
export function editedRow(row: Cell[], changes: Record<number, Cell> | undefined): Cell[] {
  if (changes === undefined) {
    return row;
  }
  const shown = row.slice();
  for (const [column, value] of Object.entries(changes)) {
    shown[Number(column)] = value;
  }
  return shown;
}

/** The loaded rows as the grid shows them (for copying): edited cells with their new values. */
export function editedRows(rows: Cell[][], changes: EditState["changes"]): Cell[][] {
  const edited = Object.keys(changes);
  if (edited.length === 0) {
    return rows;
  }
  const shown = rows.slice();
  for (const key of edited) {
    const index = Number(key);
    const row = shown[index];
    if (row !== undefined) {
      shown[index] = editedRow(row, changes[index]);
    }
  }
  return shown;
}

/** Why a cell cannot be edited now, or `null` if it can. */
export function editBlocker(statement: StatementState, row: number, column: number): string | null {
  const { editability, phase } = statement.edit;
  if (editability === null) {
    return "Checking whether this result can be edited…";
  }
  if (editability.type === "readOnly") {
    return editability.reason;
  }
  if (phase.type === "applying") {
    return "The changes are being saved";
  }
  if (isSaving(statement.edit)) {
    return "The changes are shown in the editor: apply or abort them there first";
  }
  // New rows are on their way; a change would end up in whichever row takes its place.
  if (phase.type === "refreshing" || statement.sorting) {
    return "The rows are being loaded again";
  }
  const locked = editability.locked[column];
  if (locked) {
    return locked;
  }
  const cell = statement.rows[row]?.[column];
  if (cell === undefined) {
    return "No such cell";
  }
  if (isClipped(cell)) {
    return "This value was cut for the grid (it is longer than 10 000 characters); it cannot be edited";
  }
  return null;
}

/** The changes as the backend takes them: per row, the loaded values and the new ones. */
export function rowEdits(statement: StatementState): RowEdit[] {
  return Object.entries(statement.edit.changes)
    .map(([row, columns]) => ({
      row: Number(row),
      original: statement.rows[Number(row)] ?? [],
      changes: Object.entries(columns).map(([column, value]) => ({
        column: Number(column),
        value,
      })),
    }))
    .filter((edit) => edit.changes.length > 0)
    .sort((a, b) => a.row - b.row);
}

/** One statement of a run, as the panel shows it. */
export type StatementState = {
  plan?: ExecutionPlan;
  sql: string;
  /** It only reads: sorting and export (which run it again) are offered. */
  readOnly: boolean;
  status: "pending" | "running" | "done" | "error" | "cancelled";
  /** When it started running (ms since the epoch, as the panel received it); `null` before. */
  startedAt: number | null;
  elapsedMs: number | null;
  /** Set for statements that produced a result set. */
  columns: ResultColumn[] | null;
  rows: Cell[][];
  /** More rows can be fetched with `resultId`. */
  more: boolean;
  /** Rows a data-modifying statement returned beyond the kept ones. */
  rowsDropped: number | null;
  resultId: number | null;
  loadingMore: boolean;
  /** Error message (status `error`) or why loading more failed. */
  message: string | null;
  /** Command and rows affected, for statements without a result set. */
  command: string | null;
  rowsAffected: number | null;
  /** The current sort (results re-run sorted by the database). */
  sort: SortOrder | null;
  /** A sorted re-run is in progress. */
  sorting: boolean;
  /** Editing its cells. */
  edit: EditState;
};

export const MESSAGE_LIMIT = 500;
export type DatabaseMessage = Extract<QueryEvent, { type: "databaseMessage" }>;

export type RunState = {
  runId: number;
  connectionId: string;
  status: "running" | RunStatus;
  statements: StatementState[];
  /** Index of the shown statement. */
  selected: number;
  messages: DatabaseMessage[];
  droppedMessages: number;
  showingMessages: "automatic" | "selected" | null;
  /** Why a later run of the buffer did not start (shown briefly). */
  rejection: string | null;
};

/** What the panel shows for one buffer: its last run, or why it did not start. */
export type BufferResults =
  { kind: "run"; run: RunState } | { kind: "rejected"; connectionId: string; message: string };

export type ResultsState = {
  /** By buffer path (`""` for buffers without a file). */
  buffers: Record<string, BufferResults>;
  /** Which buffer each run belongs to. */
  runs: Record<number, string>;
};

export const EMPTY_RESULTS: ResultsState = { buffers: {}, runs: {} };

export function bufferKey(path: string | null): string {
  return path ?? "";
}

function pending(sql: string, readOnly: boolean): StatementState {
  return {
    sql,
    readOnly,
    status: "pending",
    startedAt: null,
    elapsedMs: null,
    columns: null,
    rows: [],
    more: false,
    rowsDropped: null,
    resultId: null,
    loadingMore: false,
    message: null,
    command: null,
    rowsAffected: null,
    sort: null,
    sorting: false,
    edit: NO_EDITS,
  };
}

function finished(
  statement: StatementState,
  result: StatementResult,
  elapsedMs: number,
): StatementState {
  const base = { ...statement, elapsedMs };
  switch (result.type) {
    case "plan":
      return { ...base, status: "done", plan: result.plan };
    case "error":
      return { ...base, status: "error", message: result.message };
    case "cancelled":
      return { ...base, status: "cancelled" };
    case "ok": {
      const outcome = result.outcome;
      if (outcome.type === "rows") {
        return {
          ...base,
          status: "done",
          columns: outcome.columns,
          rows: outcome.page.rows,
          more: outcome.page.more && result.resultId !== null,
          rowsDropped: outcome.page.rowsDropped ?? null,
          resultId: result.resultId,
        };
      }
      return {
        ...base,
        status: "done",
        command: outcome.command,
        rowsAffected: outcome.rowsAffected,
      };
    }
  }
}

type Action =
  /** `at`: when the event arrived (ms since the epoch); the reducer stays pure. */
  | { type: "event"; event: QueryEvent; at: number }
  | { type: "messages"; runId: number; messages: DatabaseMessage[] }
  | { type: "select"; path: string | null; index: number | "messages" }
  | { type: "dismissRejection"; path: string | null }
  | { type: "loadingMore"; resultId: number; runId: number; index: number }
  | { type: "pageLoaded"; resultId: number; runId: number; index: number; page: Page }
  | { type: "pageFailed"; resultId: number; runId: number; index: number; message: string }
  | { type: "sortStarted"; runId: number; index: number }
  | {
      type: "sorted";
      runId: number;
      index: number;
      sort: SortOrder | null;
      result: SingleResult;
    }
  | { type: "sortFailed"; runId: number; index: number; message: string }
  | { type: "editability"; runId: number; index: number; editability: Editability }
  | {
      type: "editCell";
      runId: number;
      index: number;
      row: number;
      column: number;
      value: Cell;
    }
  | { type: "revertCell"; runId: number; index: number; row: number; column: number }
  | { type: "discardEdits"; runId: number; index: number }
  | { type: "prepareStarted"; runId: number; index: number; request: number }
  | { type: "prepareFailed"; runId: number; index: number; request: number; message: string }
  | { type: "reviewStarted"; runId: number; index: number; request: number; id: number }
  | { type: "reviewFailed"; runId: number; index: number; id: number; message: string };

/** Applies `update` to a statement of a run, if that run is still shown. */
function updateStatement(
  state: ResultsState,
  runId: number,
  index: number,
  update: (
    statement: StatementState,
    run: RunState,
  ) =>
    | null
    | (Partial<RunState> & {
        statement: StatementState;
      }),
): ResultsState {
  const key = state.runs[runId];
  if (key === undefined) {
    return state;
  }
  const shown = state.buffers[key];
  if (shown?.kind !== "run" || shown.run.runId !== runId) {
    return state;
  }
  const statement = shown.run.statements[index];
  if (!statement) {
    return state;
  }
  const changes = update(statement, shown.run);
  if (!changes) return state;
  const { statement: next, ...runChanges } = changes;
  const statements = shown.run.statements.map((s, i) => (i === index ? next : s));
  return {
    ...state,
    buffers: {
      ...state.buffers,
      [key]: { kind: "run", run: { ...shown.run, ...runChanges, statements } },
    },
  };
}

function updateRun(
  state: ResultsState,
  runId: number,
  update: (run: RunState) => RunState,
): ResultsState {
  const key = state.runs[runId];
  const shown = key === undefined ? undefined : state.buffers[key];
  if (key === undefined || shown?.kind !== "run" || shown.run.runId !== runId) {
    return state;
  }
  return {
    ...state,
    buffers: { ...state.buffers, [key]: { kind: "run", run: update(shown.run) } },
  };
}

/** Stops paging the statement whose open result is `resultId`. */
function closeResult(state: ResultsState, resultId: number, message: string): ResultsState {
  for (const [key, shown] of Object.entries(state.buffers)) {
    if (shown.kind !== "run") {
      continue;
    }
    const index = shown.run.statements.findIndex((s) => s.resultId === resultId);
    if (index >= 0) {
      const statements = shown.run.statements.map((s, i) =>
        i === index ? { ...s, more: false, resultId: null, loadingMore: false, message } : s,
      );
      return {
        ...state,
        buffers: { ...state.buffers, [key]: { kind: "run", run: { ...shown.run, statements } } },
      };
    }
  }
  return state;
}

/** The last statement with a result set, else the last statement. */
function lastResultSet(statements: StatementState[]): number {
  for (let i = statements.length - 1; i >= 0; i--) {
    if (statements[i]?.columns !== null) {
      return i;
    }
  }
  return Math.max(0, statements.length - 1);
}

/** Applies `update` to the edit state of a statement. */
function updateEdit(
  state: ResultsState,
  runId: number,
  index: number,
  update: (edit: EditState, statement: StatementState) => EditState,
): ResultsState {
  return updateStatement(state, runId, index, (statement) => ({
    statement: { ...statement, edit: update(statement.edit, statement) },
  }));
}

/** The statement ran again, or failed to: a refresh after saving is over. */
function refreshed(edit: EditState): EditState {
  return edit.phase.type === "refreshing" ? { ...edit, phase: { type: "editing" } } : edit;
}

/** `changes` with a cell's new value set, or removed when it is the loaded one. */
function withValue(
  changes: EditState["changes"],
  row: number,
  column: number,
  value: Cell | undefined,
): EditState["changes"] {
  const { [column]: _, ...others } = changes[row] ?? {};
  const cells = value === undefined ? others : { ...others, [column]: value };
  const { [row]: __, ...rows } = changes;
  return Object.keys(cells).length > 0 ? { ...rows, [row]: cells } : rows;
}

function appendMessages(
  state: ResultsState,
  runId: number,
  batch: DatabaseMessage[],
): ResultsState {
  return updateRun(state, runId, (run) => {
    const messages = run.messages.concat(batch);
    const open =
      run.messages.length === 0 &&
      !run.statements.some((s) => s.status === "done" || s.status === "error");
    return {
      ...run,
      messages: messages.length > MESSAGE_LIMIT ? messages.slice(-MESSAGE_LIMIT) : messages,
      droppedMessages: run.droppedMessages + Math.max(0, messages.length - MESSAGE_LIMIT),
      showingMessages: open ? "automatic" : run.showingMessages,
    };
  });
}

function applyEvent(state: ResultsState, event: QueryEvent, at: number): ResultsState {
  switch (event.type) {
    case "runStarted": {
      const key = bufferKey(event.path);
      const run: RunState = {
        runId: event.runId,
        connectionId: event.connectionId,
        status: "running",
        statements: event.statements.map((sql, i) => pending(sql, event.readOnly[i] ?? false)),
        selected: 0,
        messages: [],
        showingMessages: null,
        droppedMessages: 0,
        rejection: null,
      };
      return {
        buffers: { ...state.buffers, [key]: { kind: "run", run } },
        runs: { ...state.runs, [event.runId]: key },
      };
    }
    case "databaseMessage":
      return appendMessages(state, event.runId, [event]);
    case "statementStarted":
      return updateStatement(state, event.runId, event.index, (statement) => ({
        statement: { ...statement, status: "running", startedAt: at },
        selected: event.index,
      }));
    case "statementFinished":
      return updateStatement(state, event.runId, event.index, (statement, run) => ({
        statement: finished(statement, event.result, event.elapsedMs),
        showingMessages:
          event.result.type === "error" ||
          (run.showingMessages === "automatic" &&
            event.result.type === "ok" &&
            event.result.outcome.type === "rows")
            ? null
            : run.showingMessages,
        // A failure is what the user needs to see.
        selected: event.result.type === "error" ? event.index : run.selected,
      }));
    case "runFinished":
      return updateRun(state, event.runId, (run) => ({
        ...run,
        status: event.status,
        selected: event.status === "completed" ? lastResultSet(run.statements) : run.selected,
      }));
    case "resultClosed":
      return closeResult(state, event.resultId, event.message);
    case "editsApplying":
      return updateEdit(state, event.runId, event.index, (edit) =>
        awaits(edit, event.id) ? { ...edit, phase: { type: "applying", id: event.id } } : edit,
      );
    case "editsApplied":
      return updateEdit(state, event.runId, event.index, (edit, statement) => {
        // Cancelled just as they were applied: the rows are outdated all the
        // same. Changes made since are not lost to a reload, but the user must
        // learn that the cancelled ones went through.
        const idle =
          edit.phase.type === "editing" && changedCells(edit) === 0 && !statement.sorting;
        if (!awaits(edit, event.id) && !idle) {
          return { ...edit, message: event.message };
        }
        return {
          ...edit,
          changes: {},
          phase: { type: "refreshing", committed: event.committed },
          failedRow: null,
          message: event.message,
        };
      });
    case "editsFailed":
      return updateEdit(state, event.runId, event.index, (edit) =>
        awaits(edit, event.id)
          ? {
              ...edit,
              phase: { type: "editing" },
              failedRow: event.row,
              message: event.message,
            }
          : edit,
      );
    case "editsAborted":
      return updateEdit(state, event.runId, event.index, (edit) =>
        awaits(edit, event.id)
          ? {
              ...edit,
              phase: { type: "editing" },
              message: "Not applied; the changes are still here",
            }
          : edit,
      );
    case "runRejected": {
      const key = bufferKey(event.path);
      const shown = state.buffers[key];
      // A run still going on stays (its events keep coming); the rejection is a notice.
      if (shown?.kind === "run" && shown.run.status === "running") {
        return {
          ...state,
          buffers: {
            ...state.buffers,
            [key]: { kind: "run", run: { ...shown.run, rejection: event.message } },
          },
        };
      }
      return {
        ...state,
        buffers: {
          ...state.buffers,
          [bufferKey(event.path)]: {
            kind: "rejected",
            connectionId: event.connectionId,
            message: event.message,
          },
        },
      };
    }
  }
}

export function resultsReducer(state: ResultsState, action: Action): ResultsState {
  switch (action.type) {
    case "sortStarted":
      return updateStatement(state, action.runId, action.index, (statement) => ({
        statement: { ...statement, sorting: true, message: null },
      }));
    case "sorted":
      return updateStatement(state, action.runId, action.index, (statement) => ({
        statement: {
          ...finished(
            statement,
            { type: "ok", outcome: action.result.outcome, resultId: action.result.resultId },
            action.result.elapsedMs,
          ),
          loadingMore: false,
          message: null,
          sort: action.sort,
          sorting: false,
          edit: refreshed(statement.edit),
        },
      }));
    case "sortFailed":
      return updateStatement(state, action.runId, action.index, (statement) => {
        const { phase } = statement.edit;
        if (phase.type !== "refreshing") {
          return { statement: { ...statement, sorting: false, message: action.message } };
        }
        const edit = refreshed(statement.edit);
        const outdated = `the rows could not be loaded again (they show the values from before): ${action.message}`;
        return {
          statement: {
            ...statement,
            sorting: false,
            // The failed query may have failed the transaction (PostgreSQL), so
            // do not go on promising that a commit keeps the changes.
            edit: phase.committed ? edit : { ...edit, message: null },
            message: phase.committed
              ? `The changes are saved, but ${outdated}`
              : `The changes were made in the open transaction and are not committed (if it failed, they are lost), but ${outdated}`,
          },
        };
      });
    case "messages":
      return appendMessages(state, action.runId, action.messages);
    case "event":
      return applyEvent(state, action.event, action.at);
    case "editability":
      return updateEdit(state, action.runId, action.index, (edit) => ({
        ...edit,
        editability: action.editability,
      }));
    case "editCell":
      return updateEdit(state, action.runId, action.index, (edit, statement) => {
        if (editBlocker(statement, action.row, action.column) !== null) {
          return edit;
        }
        const loaded = statement.rows[action.row]?.[action.column];
        const value = action.value === loaded ? undefined : action.value;
        return {
          ...edit,
          changes: withValue(edit.changes, action.row, action.column, value),
          message: null,
        };
      });
    case "revertCell":
      return updateEdit(state, action.runId, action.index, (edit) =>
        edit.phase.type === "editing"
          ? { ...edit, changes: withValue(edit.changes, action.row, action.column, undefined) }
          : edit,
      );
    case "discardEdits":
      return updateEdit(state, action.runId, action.index, (edit) =>
        // Being saved, or saved: nothing left to take back.
        edit.phase.type === "applying" || edit.phase.type === "refreshing"
          ? edit
          : { ...NO_EDITS, editability: edit.editability },
      );
    case "prepareStarted":
      return updateEdit(state, action.runId, action.index, (edit) =>
        edit.phase.type === "editing"
          ? {
              ...edit,
              phase: { type: "preparing", request: action.request },
              failedRow: null,
              message: null,
            }
          : edit,
      );
    case "prepareFailed":
      return updateEdit(state, action.runId, action.index, (edit) =>
        edit.phase.type === "preparing" && edit.phase.request === action.request
          ? { ...edit, phase: { type: "editing" }, message: action.message }
          : edit,
      );
    case "reviewStarted":
      return updateEdit(state, action.runId, action.index, (edit) =>
        edit.phase.type === "preparing" && edit.phase.request === action.request
          ? { ...edit, phase: { type: "reviewing", id: action.id } }
          : edit,
      );
    case "reviewFailed":
      return updateEdit(state, action.runId, action.index, (edit) =>
        awaits(edit, action.id)
          ? { ...edit, phase: { type: "editing" }, message: action.message }
          : edit,
      );
    case "select": {
      const key = bufferKey(action.path);
      const shown = state.buffers[key];
      if (
        shown?.kind !== "run" ||
        (action.index === "messages"
          ? !shown.run.messages.length
          : !shown.run.statements[action.index])
      ) {
        return state;
      }
      return {
        ...state,
        buffers: {
          ...state.buffers,
          [key]: {
            kind: "run",
            run: {
              ...shown.run,
              showingMessages: action.index === "messages" ? "selected" : null,
              selected: action.index === "messages" ? shown.run.selected : action.index,
            },
          },
        },
      };
    }
    case "dismissRejection": {
      const key = bufferKey(action.path);
      const shown = state.buffers[key];
      if (shown?.kind !== "run" || shown.run.rejection === null) {
        return state;
      }
      return {
        ...state,
        buffers: {
          ...state.buffers,
          [key]: { kind: "run", run: { ...shown.run, rejection: null } },
        },
      };
    }
    case "loadingMore":
    case "pageLoaded":
    case "pageFailed":
      return updateStatement(state, action.runId, action.index, (statement) => {
        // Sorting replaces the result without changing the run or statement.
        if (statement.resultId !== action.resultId) return null;
        switch (action.type) {
          case "loadingMore":
            return { statement: { ...statement, loadingMore: true, message: null } };
          case "pageLoaded":
            return {
              statement: {
                ...statement,
                rows: statement.rows.concat(action.page.rows),
                more: action.page.more,
                resultId: action.page.more ? action.resultId : null,
                loadingMore: false,
              },
            };
          case "pageFailed":
            return {
              statement: {
                ...statement,
                loadingMore: false,
                more: false,
                resultId: null,
                message: action.message,
              },
            };
        }
      });
  }
}

/** "12 ms", "1.25 s", "2 min 5 s". */
export function formatDuration(ms: number): string {
  // Round to each unit's precision first and pick the unit from the rounded value,
  // so rounding never yields "1000 ms", "60.00 s" or "1 min 60 s".
  const wholeMs = Math.round(ms);
  if (wholeMs < 1000) {
    return `${wholeMs} ms`;
  }
  const hundredths = Math.round(ms / 10);
  if (hundredths < 6000) {
    return `${(hundredths / 100).toFixed(2)} s`;
  }
  const totalSeconds = Math.round(ms / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes} min ${seconds} s`;
}

function plural(n: number, word: string): string {
  return `${n.toLocaleString("en-US")} ${word}${n === 1 ? "" : "s"}`;
}

/** One-line summary of a statement for the status line. */
export function summarize(statement: StatementState): string {
  const time = statement.elapsedMs === null ? "" : ` · ${formatDuration(statement.elapsedMs)}`;
  switch (statement.status) {
    case "pending":
      return "Waiting";
    case "running":
      return "Running…";
    case "cancelled":
      return `Cancelled${time}`;
    case "error":
      return `Failed${time}`;
    case "done":
      if (statement.plan)
        return `Execution Plan · ${plural(statement.plan.nodes.length, "operation")}${time}`;
      if (statement.columns !== null) {
        const rows = plural(statement.rows.length, "row");
        if (statement.rowsDropped !== null) {
          const dropped = statement.rowsDropped.toLocaleString("en-US");
          return `${rows} shown, ${dropped} more returned but not kept${time}`;
        }
        return `${statement.more ? `${rows} loaded, more available` : rows}${time}`;
      }
      if (statement.rowsAffected !== null) {
        return `${statement.command}: ${plural(statement.rowsAffected, "row")} affected${time}`;
      }
      return `${statement.command}: done${time}`;
  }
}

/** A short tab label: the statement's first line, cut. */
export function tabLabel(sql: string, index: number): string {
  const first = sql.split("\n")[0]?.trim() ?? "";
  const cut = first.length > 28 ? `${first.slice(0, 27)}…` : first;
  return `${index + 1}: ${cut}`;
}

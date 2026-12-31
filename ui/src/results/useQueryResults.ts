import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import {
  abortEdits,
  type Cell,
  cancelExport,
  cancelQuery,
  copyRows,
  copyText,
  type Editability,
  type ExportFormat,
  type ExportSummary,
  exportResult,
  fetchResultPage,
  getResultSettings,
  onQueryEvent,
  type Page,
  previewEdits,
  type QueryEvent,
  type ResultColumn,
  type ResultSettings,
  type RowEdit,
  resultEditability,
  type SingleResult,
  setResultSettings,
  sortResult,
} from "../backend";
import { focusEditor } from "../editor/focus";
import {
  type DatabaseMessage,
  EMPTY_RESULTS,
  type ResultsState,
  resultsReducer,
  rowEdits,
  type SortOrder,
  type StatementState,
} from "./model";
import type { CopyPayload } from "./selection";

/** Where results come from (the backend; a fake in tests). */
export type ResultsSource = {
  subscribe: (handler: (event: QueryEvent) => void) => Promise<() => void>;
  fetch: (connectionId: string, resultId: number) => Promise<Page>;
  cancel: (connectionId: string) => Promise<void>;
  sort: (
    runId: number,
    index: number,
    column: number | null,
    descending: boolean,
  ) => Promise<SingleResult>;
  getSettings: () => Promise<ResultSettings>;
  setSettings: (change: Partial<ResultSettings>) => Promise<ResultSettings>;
  copyRows: (
    format: ExportFormat,
    header: boolean,
    columns: ResultColumn[],
    rows: Cell[][],
  ) => Promise<void>;
  copyText: (text: string) => Promise<void>;
  exportResult: typeof exportResult;
  cancelExport: (exportId: number) => Promise<void>;
  editability: (runId: number, index: number) => Promise<Editability>;
  previewEdits: (runId: number, index: number, edits: RowEdit[]) => Promise<void>;
  abortEdits: (runId: number, index: number) => Promise<void>;
};

const backendSource: ResultsSource = {
  subscribe: onQueryEvent,
  fetch: fetchResultPage,
  cancel: cancelQuery,
  sort: sortResult,
  getSettings: getResultSettings,
  setSettings: setResultSettings,
  copyRows,
  copyText,
  exportResult,
  cancelExport,
  editability: resultEditability,
  previewEdits,
  abortEdits,
};

/** Defaults until the backend's settings arrive. */
export const DEFAULT_SETTINGS: ResultSettings = { copyFormat: "tsv", header: true };

let nextExportId = 1;

/** An export of a statement's result: going on, or how it ended. */
export type ExportState =
  { status: "running"; id: number; rows: number } | { status: "finished"; message: string };

/** Exports are kept by run and statement (the toolbar may unmount meanwhile). */
export function exportKey(runId: number, index: number): string {
  return `${runId}:${index}`;
}

export type QueryResults = {
  state: ResultsState;
  select: (path: string | null, index: number | "messages") => void;
  /** Hides the notice that a run did not start. */
  dismissRejection: (path: string | null) => void;
  loadMore: (runId: number, index: number, connectionId: string, resultId: number) => void;
  cancel: (connectionId: string) => void;
  /** Re-runs a statement of a run sorted (`null`: unsorted). */
  sort: (runId: number, index: number, sort: SortOrder | null) => void;
  /** Copy format and header choice (remembered app-wide). */
  settings: ResultSettings;
  changeSettings: (change: Partial<ResultSettings>) => void;
  /** Puts a selection on the clipboard (rows/columns in the copy format). */
  copy: (payload: CopyPayload) => Promise<void>;
  /** Active and finished exports, by {@link exportKey}. */
  exports: Record<string, ExportState>;
  /**
   * Exports a statement's result (with its current sort) to a file chosen in a
   * save dialog; progress and outcome land in `exports`.
   */
  exportStatement: (request: {
    runId: number;
    index: number;
    format: ExportFormat;
    name: string;
  }) => void;
  cancelExport: (runId: number, index: number) => void;
  /** Forgets how a statement's export ended (its notice was seen). */
  clearExport: (runId: number, index: number) => void;
  /** Asks the backend whether a statement's result can be edited (once). */
  loadEditability: (runId: number, index: number) => void;
  /** Gives a cell a new value (the loaded value again undoes the change). */
  editCell: (runId: number, index: number, row: number, column: number, value: Cell) => void;
  /** Undoes the change of a cell. */
  revertCell: (runId: number, index: number, row: number, column: number) => void;
  /** Undoes every change of a statement's result (also while shown in Neovim). */
  discardEdits: (runId: number, index: number) => void;
  /**
   * Shows the statements that save the changes in Neovim (focused), to apply or
   * abort there; the result runs again once they were applied.
   */
  saveEdits: (runId: number, index: number) => void;
};

/** A statement of a run, if that run is still shown. */
function findStatement(state: ResultsState, runId: number, index: number): StatementState | null {
  const key = state.runs[runId];
  const shown = key === undefined ? undefined : state.buffers[key];
  if (shown?.kind !== "run" || shown.run.runId !== runId) {
    return null;
  }
  return shown.run.statements[index] ?? null;
}

/** Collects query results per buffer from the backend's events. */
export function useQueryResults(source: ResultsSource = backendSource): QueryResults {
  const [state, dispatch] = useReducer(resultsReducer, EMPTY_RESULTS);
  // The latest state, for callbacks that need a statement's rows or sort.
  const current = useRef(state);
  current.current = state;

  const sort = useCallback(
    (runId: number, index: number, order: SortOrder | null) => {
      dispatch({ type: "sortStarted", runId, index });
      source
        .sort(runId, index, order?.column ?? null, order?.descending ?? false)
        .then((result) => dispatch({ type: "sorted", runId, index, sort: order, result }))
        .catch((err: unknown) =>
          dispatch({ type: "sortFailed", runId, index, message: String(err) }),
        );
    },
    [source],
  );

  useEffect(() => {
    let active = true;
    let unsubscribe: (() => void) | undefined;
    // Flush before any intervening event so a notice cannot overtake rows,
    // a failure or a new run. Bound the queue even when timers are throttled.
    let pending: DatabaseMessage[] = [];
    let timer: number | undefined;
    function flush() {
      window.clearTimeout(timer);
      timer = undefined;
      const first = pending[0];
      if (first) {
        dispatch({ type: "messages", runId: first.runId, messages: pending });
        pending = [];
      }
    }
    source
      .subscribe((event) => {
        if (active) {
          if (event.type === "databaseMessage") {
            if (pending.length && pending[0]?.runId !== event.runId) flush();
            pending.push(event);
            if (pending.length >= 128) flush();
            else timer ??= window.setTimeout(flush, 32);
            return;
          }
          if (pending.length) flush();
          dispatch({ type: "event", event, at: Date.now() });
          // Saved: show what the database stored (in the current sort).
          if (event.type === "editsApplied") {
            const statement = findStatement(current.current, event.runId, event.index);
            if (statement) {
              sort(event.runId, event.index, statement.sort);
            }
          }
        }
      })
      .then((unlisten) => {
        if (active) {
          unsubscribe = unlisten;
        } else {
          unlisten();
        }
      })
      .catch(() => {});
    return () => {
      active = false;
      window.clearTimeout(timer);
      unsubscribe?.();
    };
  }, [source, sort]);

  const select = useCallback(
    (path: string | null, index: number | "messages") => dispatch({ type: "select", path, index }),
    [],
  );

  const dismissRejection = useCallback(
    (path: string | null) => dispatch({ type: "dismissRejection", path }),
    [],
  );

  const loadMore = useCallback(
    (runId: number, index: number, connectionId: string, resultId: number) => {
      dispatch({ type: "loadingMore", runId, index, resultId });
      source
        .fetch(connectionId, resultId)
        .then((page) => dispatch({ type: "pageLoaded", runId, index, resultId, page }))
        .catch((err: unknown) =>
          dispatch({ type: "pageFailed", runId, index, resultId, message: String(err) }),
        );
    },
    [source],
  );

  const cancel = useCallback(
    (connectionId: string) => {
      source.cancel(connectionId).catch(() => {});
    },
    [source],
  );

  // Loads and saves return full snapshots. Only the newest request may replace the UI choice.
  const settingsRequest = useRef(0);
  const [settings, setSettings] = useState<ResultSettings>(DEFAULT_SETTINGS);
  useEffect(() => {
    const request = ++settingsRequest.current;
    source
      .getSettings()
      .then((loaded) => {
        if (request === settingsRequest.current) setSettings(loaded);
      })
      .catch(() => {});
    return () => {
      settingsRequest.current++;
    };
  }, [source]);

  const changeSettings = useCallback(
    (change: Partial<ResultSettings>) => {
      const request = ++settingsRequest.current;
      setSettings((current) => ({ ...current, ...change }));
      source
        .setSettings(change)
        .then((saved) => {
          if (request === settingsRequest.current) setSettings(saved);
        })
        .catch(() => {});
    },
    [source],
  );

  const copy = useCallback(
    (payload: CopyPayload) =>
      payload.type === "text"
        ? source.copyText(payload.text)
        : source.copyRows(settings.copyFormat, settings.header, payload.columns, payload.rows),
    [source, settings],
  );

  const [exports, setExports] = useState<Record<string, ExportState>>({});

  const exportStatement = useCallback(
    (request: { runId: number; index: number; format: ExportFormat; name: string }) => {
      const id = nextExportId++;
      const key = exportKey(request.runId, request.index);
      // Only this export's own entry changes: progress messages travel on their
      // own channel and can arrive after it has finished.
      const update = (next: (current: ExportState) => ExportState | undefined) =>
        setExports((all) => {
          const current = all[key];
          if (current?.status !== "running" || current.id !== id) {
            return all;
          }
          const { [key]: _, ...rest } = all;
          const changed = next(current);
          return changed ? { ...rest, [key]: changed } : rest;
        });
      setExports((all) => ({ ...all, [key]: { status: "running", id, rows: 0 } }));
      source
        .exportResult({ ...request, header: settings.header, exportId: id }, (rows) =>
          update((current) => ({ ...current, rows })),
        )
        .then(
          (summary: ExportSummary | null) =>
            update(() =>
              summary
                ? {
                    status: "finished",
                    message: `Exported ${summary.rows.toLocaleString("en-US")} rows to ${summary.path}`,
                  }
                : undefined,
            ),
          (err: unknown) => update(() => ({ status: "finished", message: String(err) })),
        );
    },
    [source, settings],
  );

  const cancelExportOf = useCallback(
    (runId: number, index: number) => {
      const current = exports[exportKey(runId, index)];
      if (current?.status === "running") {
        source.cancelExport(current.id).catch(() => {});
      }
    },
    [source, exports],
  );

  const clearExport = useCallback((runId: number, index: number) => {
    const key = exportKey(runId, index);
    setExports((all) => {
      if (all[key]?.status !== "finished") {
        return all;
      }
      const { [key]: _, ...rest } = all;
      return rest;
    });
  }, []);

  const loadEditability = useCallback(
    (runId: number, index: number) => {
      source
        .editability(runId, index)
        .catch((err: unknown): Editability => ({ type: "readOnly", reason: String(err) }))
        .then((editability) => dispatch({ type: "editability", runId, index, editability }));
    },
    [source],
  );

  const editCell = useCallback(
    (runId: number, index: number, row: number, column: number, value: Cell) =>
      dispatch({ type: "editCell", runId, index, row, column, value }),
    [],
  );

  const revertCell = useCallback(
    (runId: number, index: number, row: number, column: number) =>
      dispatch({ type: "revertCell", runId, index, row, column }),
    [],
  );

  const discardEdits = useCallback(
    (runId: number, index: number) => {
      // Shown in Neovim: drop them there too (also when no answer would come).
      if (findStatement(current.current, runId, index)?.edit.previewing) {
        source.abortEdits(runId, index).catch(() => {});
      }
      dispatch({ type: "discardEdits", runId, index });
    },
    [source],
  );

  const saveEdits = useCallback(
    (runId: number, index: number) => {
      const statement = findStatement(current.current, runId, index);
      if (!statement || statement.edit.previewing) {
        return;
      }
      const edits = rowEdits(statement);
      if (edits.length === 0) {
        return;
      }
      dispatch({ type: "previewStarted", runId, index });
      source
        .previewEdits(runId, index, edits)
        .then(focusEditor, (err: unknown) =>
          dispatch({ type: "previewFailed", runId, index, message: String(err) }),
        );
    },
    [source],
  );

  return {
    state,
    select,
    dismissRejection,
    loadMore,
    cancel,
    sort,
    settings,
    changeSettings,
    copy,
    exports,
    exportStatement,
    cancelExport: cancelExportOf,
    clearExport,
    loadEditability,
    editCell,
    revertCell,
    discardEdits,
    saveEdits,
  };
}

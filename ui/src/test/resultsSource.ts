import { act } from "@testing-library/react";
import type {
  Cell,
  Editability,
  ExportFormat,
  ExportSummary,
  Page,
  QueryEvent,
  ResultColumn,
  ResultSettings,
  RowEdit,
  SingleResult,
} from "../backend";
import type { ResultsSource } from "../results/useQueryResults";

/** A controllable results source for tests. */
export function fakeResultsSource() {
  let handler: ((event: QueryEvent) => void) | undefined;
  const fetches: { connectionId: string; resultId: number }[] = [];
  const cancels: string[] = [];
  const sorts: { runId: number; index: number; column: number | null; descending: boolean }[] = [];
  let sortResults: (SingleResult | Error)[] = [];
  let settings: ResultSettings = { copyFormat: "tsv", header: true };
  const settingChanges: Partial<ResultSettings>[] = [];
  const copied: (
    | { type: "text"; text: string }
    | {
        type: "rows";
        format: ExportFormat;
        header: boolean;
        columns: ResultColumn[];
        rows: Cell[][];
      }
  )[] = [];
  const exports: { request: Record<string, unknown>; progress: (rows: number) => void }[] = [];
  const exportCancels: number[] = [];
  let finishExport: ((summary: ExportSummary | null | Error) => void) | undefined;
  let pages: (Page | Error)[] = [];
  let unsubscribed = 0;
  let editability: Editability | Error = { type: "readOnly", reason: "Not editable in this test" };
  const editabilityAsked: { runId: number; index: number }[] = [];
  const previews: { runId: number; index: number; edits: RowEdit[] }[] = [];
  let previewError: Error | null = null;
  let heldPrepare: Promise<void> | null = null;
  const shown: number[] = [];
  const aborts: number[] = [];
  const source: ResultsSource = {
    subscribe: (h) => {
      handler = h;
      return Promise.resolve(() => {
        unsubscribed += 1;
      });
    },
    fetch: (connectionId, resultId) => {
      fetches.push({ connectionId, resultId });
      const next = pages.shift() ?? { rows: [], more: false };
      return next instanceof Error ? Promise.reject(next) : Promise.resolve(next);
    },
    cancel: (connectionId) => {
      cancels.push(connectionId);
      return Promise.resolve();
    },
    sort: (runId, index, column, descending) => {
      sorts.push({ runId, index, column, descending });
      const next = sortResults.shift() ?? {
        outcome: { type: "rows", columns: [], page: { rows: [], more: false } },
        resultId: null,
        elapsedMs: 0,
      };
      return next instanceof Error ? Promise.reject(next) : Promise.resolve(next);
    },
    getSettings: () => Promise.resolve(settings),
    setSettings: (change) => {
      settingChanges.push(change);
      settings = { ...settings, ...change };
      return Promise.resolve(settings);
    },
    copyRows: (format, header, columns, rows) => {
      copied.push({ type: "rows", format, header, columns, rows });
      return Promise.resolve();
    },
    copyText: (text) => {
      copied.push({ type: "text", text });
      return Promise.resolve();
    },
    exportResult: (request, progress) => {
      exports.push({ request, progress });
      return new Promise((resolve, reject) => {
        finishExport = (summary) => (summary instanceof Error ? reject(summary) : resolve(summary));
      });
    },
    cancelExport: (id) => {
      exportCancels.push(id);
      return Promise.resolve();
    },
    editability: (runId, index) => {
      editabilityAsked.push({ runId, index });
      return editability instanceof Error
        ? Promise.reject(editability)
        : Promise.resolve(editability);
    },
    prepareEdits: async (runId, index, edits) => {
      const id = previews.push({ runId, index, edits });
      await heldPrepare;
      return id;
    },
    showEdits: (id) => {
      shown.push(id);
      return previewError ? Promise.reject(previewError) : Promise.resolve();
    },
    abortEdits: (id) => {
      aborts.push(id);
      return Promise.resolve();
    },
  };
  return {
    source,
    push: (...events: QueryEvent[]) =>
      act(() => {
        for (const event of events) {
          handler?.(event);
        }
      }),
    queuePages: (...next: (Page | Error)[]) => {
      pages = pages.concat(next);
    },
    queueSorts: (...next: (SingleResult | Error)[]) => {
      sortResults = sortResults.concat(next);
    },
    fetches,
    cancels,
    sorts,
    settingChanges,
    copied,
    exports,
    exportCancels,
    finishExport: (summary: ExportSummary | null | Error) =>
      act(async () => {
        finishExport?.(summary);
      }),
    unsubscribedCount: () => unsubscribed,
    /** What the next editability questions answer. */
    setEditability: (next: Editability | Error) => {
      editability = next;
    },
    editabilityAsked,
    /** Edits to prepare; the first gets the id 1, and so on. */
    previews,
    /** Ids shown in the editor. */
    shown,
    /** Ids aborted by the panel. */
    aborts,
    /** Holds back the answers to prepare requests until the returned function is called. */
    holdPrepare: () => {
      let release = () => {};
      heldPrepare = new Promise((resolve) => {
        release = resolve;
      });
      return () =>
        act(async () => {
          release();
          heldPrepare = null;
        });
    },
    /** Makes previews fail (`null`: succeed). */
    failPreviews: (error: Error | null) => {
      previewError = error;
    },
  };
}

export const NUMBER_COLUMN: ResultColumn = { name: "n", dataType: "int4", kind: "number" };
export const TEXT_COLUMN: ResultColumn = { name: "name", dataType: "text", kind: "text" };

/** Rows `[["1"], ["2"], ...]` from `from` to `to` inclusive. */
export function numberRows(from: number, to: number): string[][] {
  return Array.from({ length: to - from + 1 }, (_, i) => [String(from + i)]);
}

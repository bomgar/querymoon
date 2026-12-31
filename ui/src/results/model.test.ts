import { describe, expect, it } from "vitest";
import type { Editability, QueryEvent } from "../backend";
import { NUMBER_COLUMN, numberRows, TEXT_COLUMN } from "../test/resultsSource";
import {
  type BufferResults,
  changedCells,
  changedValue,
  EMPTY_RESULTS,
  editBlocker,
  editedRow,
  editedRows,
  formatDuration,
  isClipped,
  MAX_CELL_CHARS,
  NO_EDITS,
  nextSort,
  type ResultsState,
  type RunState,
  resultsReducer,
  rowEdits,
  type StatementState,
  summarize,
  tabLabel,
} from "./model";

function apply(...events: QueryEvent[]): ResultsState {
  return events.reduce(
    (s, event) => resultsReducer(s, { type: "event", at: 0, event }),
    EMPTY_RESULTS,
  );
}

function run(state: ResultsState, path = "/w/q.sql"): RunState {
  const shown = state.buffers[path] as BufferResults;
  if (shown.kind !== "run") {
    throw new Error(`no run for ${path}`);
  }
  return shown.run;
}

const started: Extract<QueryEvent, { type: "runStarted" }> = {
  type: "runStarted",
  runId: 1,
  path: "/w/q.sql",
  connectionId: "pg",
  statements: ["select n from t", "update t set n = 1"],
  readOnly: [true, false],
};

const rowsFinished: QueryEvent = {
  type: "statementFinished",
  runId: 1,
  index: 0,
  elapsedMs: 12,
  result: {
    type: "ok",
    outcome: {
      type: "rows",
      columns: [NUMBER_COLUMN],
      page: { rows: numberRows(1, 3), more: true },
    },
    resultId: 9,
  },
};

const updateFinished: QueryEvent = {
  type: "statementFinished",
  runId: 1,
  index: 1,
  elapsedMs: 3,
  result: {
    type: "ok",
    outcome: { type: "done", command: "UPDATE", rowsAffected: 2 },
    resultId: null,
  },
};

describe("results reducer", () => {
  it("tracks a run per buffer through its statements", () => {
    let state = apply(started);
    expect(run(state).status).toBe("running");
    expect(run(state).statements.map((s) => s.status)).toEqual(["pending", "pending"]);
    // Whether a statement only reads comes from the backend.
    expect(run(state).statements.map((s) => s.readOnly)).toEqual([true, false]);
    state = apply(started, { type: "statementStarted", runId: 1, index: 0 });
    expect(run(state).statements[0]?.status).toBe("running");
    state = apply(started, { type: "statementStarted", runId: 1, index: 0 }, rowsFinished, {
      type: "statementStarted",
      runId: 1,
      index: 1,
    });
    expect(run(state).selected).toBe(1);
    state = resultsReducer(state, { type: "event", at: 0, event: updateFinished });
    state = resultsReducer(state, {
      type: "event",
      at: 0,
      event: { type: "runFinished", runId: 1, status: "completed" },
    });
    const done = run(state);
    expect(done.status).toBe("completed");
    // A completed run shows its last result set.
    expect(done.selected).toBe(0);
    expect(done.statements[0]).toMatchObject({
      status: "done",
      columns: [NUMBER_COLUMN],
      rows: numberRows(1, 3),
      more: true,
      rowsDropped: null,
      resultId: 9,
      elapsedMs: 12,
    });
    expect(done.statements[1]).toMatchObject({ command: "UPDATE", rowsAffected: 2 });
  });

  it("records when each statement started running", () => {
    let state = apply(started);
    expect(run(state).statements.map((s) => s.startedAt)).toEqual([null, null]);
    state = resultsReducer(state, {
      type: "event",
      at: 1_000,
      event: { type: "statementStarted", runId: 1, index: 0 },
    });
    state = resultsReducer(state, { type: "event", at: 1_500, event: rowsFinished });
    state = resultsReducer(state, {
      type: "event",
      at: 2_000,
      event: { type: "statementStarted", runId: 1, index: 1 },
    });
    expect(run(state).statements.map((s) => s.startedAt)).toEqual([1_000, 2_000]);
    // Later events (finishing, selecting) keep it.
    state = resultsReducer(state, { type: "select", path: "/w/q.sql", index: 0 });
    expect(run(state).statements[0]?.startedAt).toBe(1_000);
  });

  it("keeps the count of rows a data-modifying statement did not keep", () => {
    const returning: QueryEvent = {
      ...rowsFinished,
      result: {
        type: "ok",
        outcome: {
          type: "rows",
          columns: [NUMBER_COLUMN],
          page: { rows: numberRows(1, 3), more: false, rowsDropped: 7 },
        },
        resultId: null,
      },
    };
    const state = apply(started, returning);
    expect(run(state).statements[0]).toMatchObject({ rowsDropped: 7, more: false });
  });

  it("keeps the failed statement in view", () => {
    const state = apply(
      started,
      { type: "statementStarted", runId: 1, index: 0 },
      {
        type: "statementFinished",
        runId: 1,
        index: 0,
        elapsedMs: 1,
        result: { type: "error", message: "syntax error" },
      },
      { type: "runFinished", runId: 1, status: "failed" },
    );
    expect(run(state).selected).toBe(0);
    expect(run(state).statements[0]).toMatchObject({ status: "error", message: "syntax error" });
    expect(run(state).statements[1]?.status).toBe("pending");
  });

  it("records cancelled statements and runs", () => {
    const state = apply(
      started,
      { type: "statementStarted", runId: 1, index: 0 },
      {
        type: "statementFinished",
        runId: 1,
        index: 0,
        elapsedMs: 50,
        result: { type: "cancelled" },
      },
      { type: "runFinished", runId: 1, status: "cancelled" },
    );
    expect(run(state).status).toBe("cancelled");
    expect(run(state).statements[0]?.status).toBe("cancelled");
  });

  it("selects the last statement when no statement returned rows", () => {
    const state = apply(
      { ...started, statements: ["update t set n = 1"] },
      { ...updateFinished, index: 0 },
      { type: "runFinished", runId: 1, status: "completed" },
    );
    expect(run(state).selected).toBe(0);
  });

  it("replaces a buffer's results with the next run and ignores stale events", () => {
    let state = apply(started, rowsFinished);
    state = resultsReducer(state, {
      type: "event",
      at: 0,
      event: { ...started, runId: 2, statements: ["select 2"] },
    });
    expect(run(state).runId).toBe(2);
    // Events of the replaced run change nothing.
    const after = resultsReducer(state, {
      type: "event",
      at: 0,
      event: { type: "runFinished", runId: 1, status: "completed" },
    });
    expect(after).toBe(state);
    expect(
      resultsReducer(state, { type: "event", at: 0, event: { ...updateFinished, runId: 99 } }),
    ).toBe(state);
    expect(
      resultsReducer(state, {
        type: "event",
        at: 0,
        event: { ...updateFinished, runId: 2, index: 7 },
      }),
    ).toBe(state);
  });

  it("keeps results of different buffers apart", () => {
    const state = apply(started, { ...started, runId: 2, path: null, statements: ["select 1"] });
    expect(run(state).runId).toBe(1);
    expect(run(state, "").runId).toBe(2);
  });

  it("shows rejected runs", () => {
    const state = apply({
      type: "runRejected",
      path: "/w/q.sql",
      connectionId: "pg",
      message: "busy",
    });
    expect(state.buffers["/w/q.sql"]).toEqual({
      kind: "rejected",
      connectionId: "pg",
      message: "busy",
    });
  });

  it("keeps a running run when the next one is rejected, with a notice", () => {
    const rejected: QueryEvent = {
      type: "runRejected",
      path: "/w/q.sql",
      connectionId: "pg",
      message: "A query is already running on pg",
    };
    let state = apply(started, { type: "statementStarted", runId: 1, index: 0 }, rejected);
    expect(run(state)).toMatchObject({ runId: 1, rejection: "A query is already running on pg" });
    // Its events still arrive.
    state = resultsReducer(state, { type: "event", at: 0, event: rowsFinished });
    expect(run(state).statements[0]?.rows).toEqual(numberRows(1, 3));
    state = resultsReducer(state, { type: "dismissRejection", path: "/w/q.sql" });
    expect(run(state).rejection).toBeNull();
    expect(resultsReducer(state, { type: "dismissRejection", path: "/w/q.sql" })).toBe(state);
    expect(resultsReducer(state, { type: "dismissRejection", path: "/other" })).toBe(state);
    // A finished run is replaced by the rejection.
    state = resultsReducer(state, {
      type: "event",
      at: 0,
      event: { type: "runFinished", runId: 1, status: "completed" },
    });
    state = resultsReducer(state, { type: "event", at: 0, event: rejected });
    expect(state.buffers["/w/q.sql"]?.kind).toBe("rejected");
  });

  it("selects statements by tab", () => {
    const state = apply(started);
    const selected = resultsReducer(state, { type: "select", path: "/w/q.sql", index: 1 });
    expect(run(selected).selected).toBe(1);
    expect(resultsReducer(state, { type: "select", path: "/w/q.sql", index: 5 })).toBe(state);
    expect(resultsReducer(state, { type: "select", path: "/other", index: 0 })).toBe(state);
  });

  it("appends loaded pages and stops when the result is exhausted", () => {
    let state = apply(started, rowsFinished);
    state = resultsReducer(state, { type: "loadingMore", resultId: 9, runId: 1, index: 0 });
    expect(run(state).statements[0]?.loadingMore).toBe(true);
    state = resultsReducer(state, {
      type: "pageLoaded",
      resultId: 9,
      runId: 1,
      index: 0,
      page: { rows: numberRows(4, 5), more: true },
    });
    expect(run(state).statements[0]).toMatchObject({
      rows: numberRows(1, 5),
      more: true,
      resultId: 9,
    });
    state = resultsReducer(state, {
      type: "pageLoaded",
      resultId: 9,
      runId: 1,
      index: 0,
      page: { rows: numberRows(6, 6), more: false },
    });
    expect(run(state).statements[0]).toMatchObject({
      rows: numberRows(1, 6),
      more: false,
      resultId: null,
      loadingMore: false,
    });
  });

  it("stops paging when loading fails", () => {
    const state = resultsReducer(apply(started, rowsFinished), {
      type: "pageFailed",
      resultId: 9,
      runId: 1,
      index: 0,
      message: "this result is closed",
    });
    expect(run(state).statements[0]).toMatchObject({
      more: false,
      resultId: null,
      message: "this result is closed",
    });
  });

  it("stops paging a result closed by the backend", () => {
    const state = apply(started, rowsFinished, {
      type: "resultClosed",
      connectionId: "pg",
      resultId: 9,
      message: "Closed after 1 min without scrolling",
    });
    expect(run(state).statements[0]).toMatchObject({
      more: false,
      resultId: null,
      message: "Closed after 1 min without scrolling",
      rows: numberRows(1, 3),
    });
    const rejected = apply({ type: "runRejected", path: "/x", connectionId: "pg", message: "m" });
    const unknown = resultsReducer(rejected, {
      type: "event",
      at: 0,
      event: { type: "resultClosed", connectionId: "pg", resultId: 1, message: "x" },
    });
    expect(unknown).toBe(rejected);
  });

  it("keeps a captured plan as the statement's result", () => {
    const node = {
      parent: null,
      operation: "Seq Scan",
      details: "",
      timeMs: null,
      cost: "1.5",
      estimated: "10",
      actual: null,
      loops: null,
    };
    const plan = { raw: "[]", warning: null, planningMs: null, executionMs: null, nodes: [node] };
    const state = apply(
      { ...started, statements: ["select n from t"], readOnly: [true] },
      {
        type: "statementFinished",
        runId: 1,
        index: 0,
        elapsedMs: 3,
        result: { type: "plan", plan },
      },
    );
    const statement = run(state).statements[0] as StatementState;
    expect(statement).toMatchObject({ status: "done", plan, columns: null });
    expect(summarize(statement)).toBe("Execution Plan · 1 operation · 3 ms");
    expect(summarize({ ...statement, plan: { ...plan, nodes: [node, node] } })).toBe(
      "Execution Plan · 2 operations · 3 ms",
    );
  });

  it("shows results closed because another statement ran as complete as loaded", () => {
    const twoQueries = { ...started, statements: ["select n from t", "select n from u"] };
    let state = apply(
      twoQueries,
      rowsFinished,
      { type: "statementStarted", runId: 1, index: 1 },
      {
        type: "resultClosed",
        connectionId: "pg",
        resultId: 9,
        message: "Closed when another statement ran on pg",
      },
      { ...rowsFinished, index: 1, result: { ...rowsFinished.result, resultId: 10 } } as QueryEvent,
    );
    expect(run(state).statements[0]).toMatchObject({
      more: false,
      resultId: null,
      rows: numberRows(1, 3),
      message: "Closed when another statement ran on pg",
    });
    expect(summarize(run(state).statements[0] as StatementState)).toBe("3 rows · 12 ms");
    expect(run(state).statements[1]).toMatchObject({ more: true, resultId: 10 });
    // Discard late pages so the closed result keeps only the rows already displayed.
    state = resultsReducer(state, {
      type: "pageLoaded",
      resultId: 9,
      runId: 1,
      index: 0,
      page: { rows: numberRows(4, 4), more: true },
    });
    expect(run(state).statements[0]).toMatchObject({
      rows: numberRows(1, 3),
      more: false,
      resultId: null,
    });
  });

  it("cycles sorting ascending, descending, off", () => {
    expect(nextSort(null, 2)).toEqual({ column: 2, descending: false });
    expect(nextSort({ column: 2, descending: false }, 2)).toEqual({ column: 2, descending: true });
    expect(nextSort({ column: 2, descending: true }, 2)).toBeNull();
    expect(nextSort({ column: 2, descending: true }, 0)).toEqual({ column: 0, descending: false });
  });

  it("replaces a statement's rows with the sorted result, or keeps them on failure", () => {
    let state = apply(started, rowsFinished);
    state = resultsReducer(state, { type: "sortStarted", runId: 1, index: 0 });
    expect(run(state).statements[0]?.sorting).toBe(true);
    state = resultsReducer(state, {
      type: "sorted",
      runId: 1,
      index: 0,
      sort: { column: 0, descending: true },
      result: {
        outcome: {
          type: "rows",
          columns: [NUMBER_COLUMN],
          page: { rows: numberRows(3, 3), more: true },
        },
        resultId: 11,
        elapsedMs: 4,
      },
    });
    expect(run(state).statements[0]).toMatchObject({
      rows: numberRows(3, 3),
      more: true,
      resultId: 11,
      elapsedMs: 4,
      sort: { column: 0, descending: true },
      sorting: false,
      sql: "select n from t",
    });
    const failed = resultsReducer(
      resultsReducer(state, { type: "sortStarted", runId: 1, index: 0 }),
      { type: "sortFailed", runId: 1, index: 0, message: "busy" },
    );
    expect(run(failed).statements[0]).toMatchObject({
      rows: numberRows(3, 3),
      sorting: false,
      message: "busy",
      sort: { column: 0, descending: true },
    });
  });

  it("does not offer more rows without a result id", () => {
    const state = apply(started, {
      ...rowsFinished,
      result: { ...rowsFinished.result, resultId: null } as typeof rowsFinished.result,
    } as QueryEvent);
    expect(run(state).statements[0]?.more).toBe(false);
  });
});

function statement(overrides: Partial<StatementState>): StatementState {
  return {
    sql: "select 1",
    readOnly: true,
    status: "done",
    startedAt: null,
    elapsedMs: 5,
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
    ...overrides,
  };
}

describe("formatting", () => {
  it("formats durations", () => {
    expect(formatDuration(12.4)).toBe("12 ms");
    expect(formatDuration(1250)).toBe("1.25 s");
    expect(formatDuration(125_000)).toBe("2 min 5 s");
    expect(formatDuration(0)).toBe("0 ms");
    expect(formatDuration(999.4)).toBe("999 ms");
    expect(formatDuration(59_994)).toBe("59.99 s");
    expect(formatDuration(60_000)).toBe("1 min 0 s");
    expect(formatDuration(119_400)).toBe("1 min 59 s");
  });

  it("rounds durations before picking the unit", () => {
    expect(formatDuration(999.6)).toBe("1.00 s");
    expect(formatDuration(59_996)).toBe("1 min 0 s");
    expect(formatDuration(59_999)).toBe("1 min 0 s");
    expect(formatDuration(119_600)).toBe("2 min 0 s");
    expect(formatDuration(3_599_700)).toBe("60 min 0 s");
  });

  it("summarizes statements", () => {
    expect(summarize(statement({ status: "pending" }))).toBe("Waiting");
    expect(summarize(statement({ status: "running", elapsedMs: null }))).toBe("Running…");
    expect(summarize(statement({ status: "cancelled" }))).toBe("Cancelled · 5 ms");
    expect(summarize(statement({ status: "error" }))).toBe("Failed · 5 ms");
    expect(summarize(statement({ columns: [NUMBER_COLUMN], rows: numberRows(1, 1) }))).toBe(
      "1 row · 5 ms",
    );
    expect(
      summarize(statement({ columns: [NUMBER_COLUMN], rows: numberRows(1, 1500), more: true })),
    ).toBe("1,500 rows loaded, more available · 5 ms");
    expect(
      summarize(statement({ columns: [NUMBER_COLUMN], rows: numberRows(1, 2), rowsDropped: 1500 })),
    ).toBe("2 rows shown, 1,500 more returned but not kept · 5 ms");
    expect(summarize(statement({ command: "DELETE", rowsAffected: 3 }))).toBe(
      "DELETE: 3 rows affected · 5 ms",
    );
    expect(summarize(statement({ command: "CREATE", elapsedMs: null }))).toBe("CREATE: done");
  });

  it("labels tabs with the statement's first line", () => {
    expect(tabLabel("select 1\nfrom t", 0)).toBe("1: select 1");
    expect(tabLabel("select a_very_long_column_name, another_one from t", 2)).toBe(
      "3: select a_very_long_column_n…",
    );
  });
});

describe("editing cells", () => {
  const editable: Editability = {
    type: "editable",
    table: "public.t",
    locked: ["Identifies the row (primary key); not edited", null],
  };
  const columns = [NUMBER_COLUMN, TEXT_COLUMN];
  const loaded = apply(started, {
    type: "statementFinished",
    runId: 1,
    index: 0,
    elapsedMs: 1,
    result: {
      type: "ok",
      outcome: {
        type: "rows",
        columns,
        page: {
          rows: [
            ["1", "a"],
            ["2", null],
            ["3", `${"x".repeat(MAX_CELL_CHARS)}…`],
          ],
          more: false,
        },
      },
      resultId: null,
    },
  });
  const act = (state: ResultsState, ...actions: Parameters<typeof resultsReducer>[1][]) =>
    actions.reduce(resultsReducer, state);
  const edit = (state: ResultsState) => (run(state).statements[0] as StatementState).edit;
  const withEditability = act(loaded, {
    type: "editability",
    runId: 1,
    index: 0,
    editability: editable,
  });
  const cell = (row: number, column: number, value: string | null) =>
    ({ type: "editCell", runId: 1, index: 0, row, column, value }) as const;

  it("starts without changes and learns whether cells can be edited", () => {
    expect(edit(loaded)).toEqual(NO_EDITS);
    expect(edit(withEditability).editability).toEqual(editable);
  });

  it("keeps new values, and forgets them when the loaded value comes back", () => {
    const changed = act(withEditability, cell(0, 1, "b"), cell(1, 1, "c"), cell(1, 1, null));
    expect(edit(changed).changes).toEqual({ 0: { 1: "b" } });
    expect(changedCells(edit(changed))).toBe(1);
    expect(changedValue(edit(changed), 0, 1)).toBe("b");
    expect(changedValue(edit(changed), 1, 1)).toBeUndefined();
    const statement = run(changed).statements[0] as StatementState;
    expect(rowEdits(statement)).toEqual([
      { row: 0, original: ["1", "a"], changes: [{ column: 1, value: "b" }] },
    ]);
    const reverted = act(changed, { type: "revertCell", runId: 1, index: 0, row: 0, column: 1 });
    expect(edit(reverted).changes).toEqual({});
    const two = act(withEditability, cell(1, 1, "x"), cell(0, 1, "y"));
    expect(rowEdits(run(two).statements[0] as StatementState).map((e) => e.row)).toEqual([0, 1]);
    expect(edit(act(two, { type: "discardEdits", runId: 1, index: 0 })).changes).toEqual({});
  });

  it("applies the changes to the rows as the grid shows them", () => {
    const loaded = [
      ["1", "a"],
      ["2", "b"],
    ];
    expect(editedRows(loaded, {})).toBe(loaded);
    expect(editedRow(loaded[0] ?? [], undefined)).toBe(loaded[0]);
    expect(editedRow(["1", "a"], { 1: null })).toEqual(["1", null]);
    // Changes to rows that are not loaded are ignored; the loaded rows stay as they are.
    expect(editedRows(loaded, { 1: { 0: "x", 1: null }, 5: { 0: "y" } })).toEqual([
      ["1", "a"],
      ["x", null],
    ]);
    expect(loaded[1]).toEqual(["2", "b"]);
  });

  it("refuses edits that the result does not allow", () => {
    const statement = (state: ResultsState) => run(state).statements[0] as StatementState;
    expect(editBlocker(statement(loaded), 0, 1)).toMatch(/Checking/);
    expect(editBlocker(statement(withEditability), 0, 0)).toMatch(/primary key/);
    expect(editBlocker(statement(withEditability), 2, 1)).toMatch(/cut for the grid/);
    expect(editBlocker(statement(withEditability), 9, 1)).toBe("No such cell");
    expect(editBlocker(statement(withEditability), 0, 1)).toBeNull();
    const readOnly = act(loaded, {
      type: "editability",
      runId: 1,
      index: 0,
      editability: { type: "readOnly", reason: "no key" },
    });
    expect(editBlocker(statement(readOnly), 0, 1)).toBe("no key");
    expect(edit(act(readOnly, cell(0, 1, "b"))).changes).toEqual({});
    expect(edit(act(withEditability, cell(0, 0, "9"))).changes).toEqual({});
    expect(isClipped("x")).toBe(false);
    expect(isClipped(null)).toBe(false);
  });

  const at = { runId: 1, index: 0 };
  const event = (e: QueryEvent) => ({ type: "event", at: 0, event: e }) as const;
  const changed = act(withEditability, cell(0, 1, "b"));
  const preparing = act(changed, { type: "prepareStarted", ...at, request: 1 });
  const reviewing = act(preparing, { type: "reviewStarted", ...at, request: 1, id: 7 });
  const applying = act(reviewing, event({ type: "editsApplying", id: 7, ...at }));
  const refreshing = act(
    applying,
    event({ type: "editsApplied", id: 7, ...at, committed: true, message: "saved" }),
  );
  const blocker = (state: ResultsState) =>
    editBlocker(run(state).statements[0] as StatementState, 0, 1);

  it("locks the changes from preparing until the rows are loaded again", () => {
    expect(edit(preparing).phase).toEqual({ type: "preparing", request: 1 });
    expect(edit(reviewing).phase).toEqual({ type: "reviewing", id: 7 });
    expect(edit(applying).phase).toEqual({ type: "applying", id: 7 });
    expect(edit(refreshing)).toMatchObject({
      phase: { type: "refreshing", committed: true },
      changes: {},
      message: "saved",
    });
    expect(blocker(preparing)).toMatch(/apply or abort/);
    expect(blocker(reviewing)).toMatch(/apply or abort/);
    expect(blocker(applying)).toMatch(/being saved/);
    expect(blocker(refreshing)).toMatch(/loaded again/);
    for (const state of [preparing, reviewing, applying]) {
      const locked = act(
        state,
        cell(1, 1, "z"),
        { type: "revertCell", ...at, row: 0, column: 1 },
        { type: "prepareStarted", ...at, request: 2 },
      );
      expect(edit(locked)).toEqual(edit(state));
    }
    // Too late to take back once they are applied.
    expect(edit(act(applying, { type: "discardEdits", ...at }))).toEqual(edit(applying));
  });

  it("keeps the changes however a review ends without saving", () => {
    const aborted = act(reviewing, event({ type: "editsAborted", id: 7, ...at }));
    const failed = act(
      applying,
      event({ type: "editsFailed", id: 7, ...at, row: 0, message: "conflict" }),
    );
    const unprepared = act(preparing, {
      type: "prepareFailed",
      ...at,
      request: 1,
      message: "no such row",
    });
    const notShown = act(reviewing, { type: "reviewFailed", ...at, id: 7, message: "no editor" });
    for (const state of [aborted, failed, unprepared, notShown]) {
      expect(edit(state)).toMatchObject({ phase: { type: "editing" }, changes: { 0: { 1: "b" } } });
      expect(blocker(state)).toBeNull();
    }
    expect(edit(aborted).message).toMatch(/Not applied/);
    expect(edit(failed)).toMatchObject({ failedRow: 0, message: "conflict" });
    expect(edit(unprepared).message).toBe("no such row");
    expect(edit(notShown).message).toBe("no editor");
    // Editing again clears the message; a new review clears the failed row.
    expect(edit(act(failed, cell(1, 1, "q"))).message).toBeNull();
    expect(edit(act(failed, { type: "prepareStarted", ...at, request: 2 })).failedRow).toBeNull();
  });

  it("ignores answers and events of another review", () => {
    for (const stale of [
      event({ type: "editsApplying", id: 6, ...at }),
      event({ type: "editsFailed", id: 6, ...at, row: 0, message: "old" }),
      event({ type: "editsAborted", id: 6, ...at }),
      { type: "reviewFailed", ...at, id: 6, message: "old" } as const,
      { type: "prepareFailed", ...at, request: 0, message: "old" } as const,
      { type: "reviewStarted", ...at, request: 0, id: 6 } as const,
    ]) {
      for (const state of [changed, preparing, reviewing, applying]) {
        expect(edit(act(state, stale))).toEqual(edit(state));
      }
    }
    // Cancelled: its abort says nothing about changes that are gone.
    const discarded = act(reviewing, { type: "discardEdits", ...at });
    expect(edit(discarded)).toEqual({ ...NO_EDITS, editability: editable });
    const quiet = act(discarded, event({ type: "editsAborted", id: 7, ...at }));
    expect(edit(quiet)).toEqual(edit(discarded));
    // Cancelled too late: they are saved, so the rows are loaded again.
    const late = act(
      discarded,
      event({ type: "editsApplied", id: 7, ...at, committed: true, message: "saved" }),
    );
    expect(edit(late)).toMatchObject({
      phase: { type: "refreshing", committed: true },
      message: "saved",
    });
    // With new changes since, they are not reloaded away, but the save is reported.
    for (const state of [changed, preparing, reviewing]) {
      const told = act(
        state,
        event({ type: "editsApplied", id: 6, ...at, committed: true, message: "saved" }),
      );
      expect(edit(told)).toEqual({ ...edit(state), message: "saved" });
    }
  });

  it("tells a failed reload after saving from a failed save", () => {
    const rerun = act(refreshing, { type: "sortStarted", ...at });
    const failed = act(rerun, { type: "sortFailed", ...at, message: "timeout" });
    expect(edit(failed)).toMatchObject({
      phase: { type: "editing" },
      changes: {},
      failedRow: null,
      message: "saved",
    });
    expect(run(failed).statements[0]?.message).toMatch(/^The changes are saved, but .*: timeout$/);
    // In an open transaction the failed query may have undone them: nothing is "saved".
    const open = act(
      applying,
      event({ type: "editsApplied", id: 7, ...at, committed: false, message: "commit to keep" }),
      { type: "sortStarted", ...at },
      { type: "sortFailed", ...at, message: "timeout" },
    );
    expect(edit(open)).toMatchObject({ phase: { type: "editing" }, message: null });
    expect(run(open).statements[0]?.message).toMatch(/open transaction and are not committed/);
    expect(run(open).statements[0]?.message).not.toMatch(/saved/);
    const sorting = act(withEditability, { type: "sortStarted", ...at });
    expect(blocker(sorting)).toMatch(/loaded again/);
    const plain = act(sorting, { type: "sortFailed", ...at, message: "timeout" });
    expect(run(plain).statements[0]?.message).toBe("timeout");
  });
});

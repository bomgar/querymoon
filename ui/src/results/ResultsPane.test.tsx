import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type {
  ActiveBuffer,
  Cell,
  Page,
  QueryEvent,
  ResultSettings,
  SingleResult,
} from "../backend";
import { FOCUS_EDITOR_EVENT } from "../editor/focus";
import { deferred } from "../test/deferred";
import { fakeResultsSource, NUMBER_COLUMN, numberRows, TEXT_COLUMN } from "../test/resultsSource";
import { UiSizesContext, uiSizes } from "../uiSizes";
import { MESSAGE_LIMIT } from "./model";
import { exportName, REJECTION_NOTICE_MS, ResultsPane } from "./ResultsPane";
import styles from "./ResultsPane.module.css";
import { NOT_EXPORTED } from "./ResultToolbar";
import { useQueryResults } from "./useQueryResults";

function Harness({
  source,
  active,
}: {
  source: ReturnType<typeof fakeResultsSource>["source"];
  active: ActiveBuffer;
}) {
  const results = useQueryResults(source);
  return <ResultsPane results={results} active={active} />;
}

const FILE: ActiveBuffer = { path: "/w/q.sql", connectionId: "pg" };

function startRun(statements: string[], runId = 1, path: string | null = FILE.path): QueryEvent {
  // The backend decides; here everything but DML only reads.
  const readOnly = statements.map((s) => !/^\s*(insert|update|delete)\b/i.test(s));
  return { type: "runStarted", runId, path, connectionId: "pg", statements, readOnly };
}

function rows(index: number, page: Cell[][], more = false, runId = 1): QueryEvent {
  return {
    type: "statementFinished",
    runId,
    index,
    elapsedMs: 7,
    result: {
      type: "ok",
      outcome: {
        type: "rows",
        columns: [NUMBER_COLUMN, TEXT_COLUMN],
        page: { rows: page, more },
      },
      resultId: more ? 42 : null,
    },
  };
}

async function setup(active: ActiveBuffer = FILE) {
  const fake = fakeResultsSource();
  const view = render(<Harness source={fake.source} active={active} />);
  await screen.findByText("Run a query to see results");
  return { fake, view };
}

describe("ResultsPane", () => {
  it("shows a running query with a cancel button", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select pg_sleep(10)"]), {
      type: "statementStarted",
      runId: 1,
      index: 0,
    });
    expect(screen.getAllByText("Running…").length).toBeGreaterThan(0);
    expect(screen.getByText("pg")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Cancel query" }));
    expect(fake.cancels).toEqual(["pg"]);
    fake.push(
      {
        type: "statementFinished",
        runId: 1,
        index: 0,
        elapsedMs: 900,
        result: { type: "cancelled" },
      },
      { type: "runFinished", runId: 1, status: "cancelled" },
    );
    expect(screen.queryByRole("button", { name: "Cancel query" })).not.toBeInTheDocument();
    expect(screen.getByText("Cancelled")).toBeInTheDocument();
  });

  it("renders result rows in a table with typed cells", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["select n, name from t"]),
      rows(0, [
        ["1", "Ada"],
        ["2", null],
      ]),
      { type: "runFinished", runId: 1, status: "completed" },
    );
    const table = screen.getByRole("table");
    expect(screen.getAllByRole("columnheader").map((h) => h.textContent)).toEqual([
      "",
      "n",
      "name",
    ]);
    expect(screen.getByRole("columnheader", { name: "n" })).toHaveAttribute("title", "int4");
    const cells = screen.getAllByRole("cell");
    expect(cells.map((c) => c.textContent)).toEqual(["1", "Ada", "2", "NULL"]);
    expect(cells[0]).toHaveAttribute("data-kind", "number");
    expect(cells[3]).toHaveAttribute("data-kind", "null");
    expect(table).toHaveAttribute("aria-rowcount", "3");
    expect(screen.getByText("2 rows · 7 ms")).toBeInTheDocument();
    expect(screen.queryByRole("tablist")).not.toBeInTheDocument();
  });

  it("renders only the rows in view", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select n from big"]), rows(0, numberRows(1, 10_000)));
    const rendered = screen.getAllByRole("row").length;
    expect(rendered).toBeGreaterThan(10);
    expect(rendered).toBeLessThan(100);
    // The scroll container wraps the table.
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    Object.defineProperty(grid, "scrollHeight", { value: 10001 * 22 });
    fireEvent.keyDown(grid, { key: "G" });
    expect(grid.scrollTop).toBe(10001 * 22 - 400);
    fireEvent.scroll(grid);
    expect(
      screen.getByText("10000", { selector: 'th[scope="row"]' }).closest("tr"),
    ).toHaveAttribute("aria-rowindex", "10001");
    grid.scrollTop = 5000 * 22;
    fireEvent.scroll(grid);
    expect(screen.getByText("5001", { selector: 'th[scope="row"]' })).toBeInTheDocument();
    expect(screen.queryByText("1", { selector: 'th[scope="row"]' })).not.toBeInTheDocument();
  });

  it.each([10, 24])(
    "pages and scrolls by the row height with an editor font of %d px",
    async (mono) => {
      const sizes = uiSizes(7.5, mono);
      const height = sizes.gridRowHeight;
      const fake = fakeResultsSource();
      render(
        <UiSizesContext value={sizes}>
          <Harness source={fake.source} active={FILE} />
        </UiSizesContext>,
      );
      await screen.findByText("Run a query to see results");
      fake.push(startRun(["select n from big"]), rows(0, numberRows(1, 10_000)));
      const grid = screen.getByRole("table").parentElement as HTMLElement;
      Object.defineProperty(grid, "scrollHeight", { value: 10_001 * height });
      const top = (row: string) =>
        screen.getByText(row, { selector: 'th[scope="row"]' }).closest("tr")?.style.top;
      expect(top("2")).toBe(`${height}px`);
      fireEvent.keyDown(grid, { key: "g" });
      fireEvent.keyDown(grid, { key: "g" });
      fireEvent.keyDown(grid, { key: "d", ctrlKey: true });
      const half = Math.floor(Math.floor(400 / height) / 2);
      expect(grid.querySelector("[data-cursor]")?.closest("tr")).toHaveAttribute(
        "aria-rowindex",
        String(half + 2),
      );
      fireEvent.keyDown(grid, { key: "G" });
      expect(grid.scrollTop).toBe(10_001 * height - 400);
      fireEvent.scroll(grid);
      expect(top("10000")).toBe(`${9_999 * height}px`);
    },
  );

  it("keeps the same rows in view when the editor's font size changes", async () => {
    const fake = fakeResultsSource();
    const pane = (mono: number) => (
      <UiSizesContext value={uiSizes(9.75, mono)}>
        <Harness source={fake.source} active={FILE} />
      </UiSizesContext>
    );
    const { rerender } = render(pane(13));
    await screen.findByText("Run a query to see results");
    fake.push(startRun(["select n from big"]), rows(0, numberRows(1, 10_000)));
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    const body = grid.querySelector("tbody") as HTMLElement;
    // Like a browser, never past the content, also when the content shrinks.
    let offset = 0;
    const limit = (top: number) => Math.min(top, Number.parseFloat(body.style.height) + 22 - 400);
    Object.defineProperty(grid, "scrollTop", {
      get: () => {
        offset = limit(offset);
        return offset;
      },
      set: (top: number) => {
        offset = limit(top);
      },
    });
    grid.scrollTop = 9_900 * 22;
    fireEvent.scroll(grid);
    rerender(pane(26));
    expect(grid.scrollTop).toBe(9_900 * 44);
    fireEvent.scroll(grid);
    expect(screen.getByText("9901", { selector: 'th[scope="row"]' }).closest("tr")?.style.top).toBe(
      `${9_900 * 44}px`,
    );
    rerender(pane(13));
    expect(grid.scrollTop).toBe(9_900 * 22);
  });

  it("keeps the cursor and the same columns in view when the editor's font size changes", async () => {
    const viewport = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(300);
    const fake = fakeResultsSource();
    const pane = (mono: number) => (
      <UiSizesContext value={uiSizes(9.75, mono)}>
        <Harness source={fake.source} active={FILE} />
      </UiSizesContext>
    );
    const { rerender } = render(pane(13));
    await screen.findByText("Run a query to see results");
    fake.push(startRun(["select n from big"]), rows(0, numberRows(1, 100)));
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    const widths = () =>
      (grid.querySelector("tr") as HTMLElement).style.gridTemplateColumns
        .split(" ")
        .map(Number.parseFloat);
    // Row 17 is the last one that fits below the header.
    fireEvent.keyDown(grid, { key: "g" });
    fireEvent.keyDown(grid, { key: "g" });
    for (let i = 0; i < 16; i++) fireEvent.keyDown(grid, { key: "j" });
    grid.scrollTop = 0;
    // Half way into the first column.
    grid.scrollLeft = (widths()[1] ?? 0) / 2;
    fireEvent.scroll(grid);
    rerender(pane(26));
    expect(grid.scrollLeft).toBeCloseTo((widths()[1] ?? 0) / 2);
    expect(grid.scrollTop).toBe(17 * 44 - (400 - 44));
    viewport.mockRestore();
  });

  it("keeps the scroll offset when appending a page and resets it after a sort", async () => {
    const { fake } = await setup();
    fake.queuePages({ rows: numberRows(201, 400), more: false });
    fake.push(startRun(["select n from t"]), rows(0, numberRows(1, 200), true), {
      type: "runFinished",
      runId: 1,
      status: "completed",
    });
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    expect(fake.fetches).toHaveLength(0);
    grid.scrollTop = 160 * 22;
    fireEvent.scroll(grid);
    await screen.findByText("400 rows · 7 ms");
    expect(grid.scrollTop).toBe(160 * 22);
    expect(screen.getByText("161", { selector: 'th[scope="row"]' })).toBeInTheDocument();
    fake.queueSorts({
      outcome: {
        type: "rows",
        columns: [NUMBER_COLUMN, TEXT_COLUMN],
        page: { rows: numberRows(1, 400), more: false },
      },
      resultId: null,
      elapsedMs: 3,
    });
    await userEvent.click(screen.getByRole("columnheader", { name: "n" }));
    await screen.findByText("400 rows · 3 ms");
    expect(grid.scrollTop).toBe(0);
    fireEvent.scroll(grid);
    // The virtualizer's timer for the end of scrolling may have read the new offset
    // just before. It then ignores this event, and its own render is still to come.
    expect(await screen.findByText("1", { selector: 'th[scope="row"]' })).toBeInTheDocument();
  });

  it("loads more rows near the end", async () => {
    const { fake } = await setup();
    fake.queuePages({ rows: numberRows(31, 40).map((r) => [r[0] ?? "", "x"]), more: false });
    fake.push(
      startRun(["select n from t"]),
      rows(
        0,
        numberRows(1, 30).map((r) => [r[0] ?? "", "x"]),
        true,
      ),
      { type: "runFinished", runId: 1, status: "completed" },
    );
    // 30 rows are within the prefetch distance: the next page is requested at once.
    expect(await screen.findByText("40 rows · 7 ms")).toBeInTheDocument();
    expect(fake.fetches).toEqual([{ connectionId: "pg", resultId: 42 }]);
  });

  it("explains when an idle result was closed", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["select n from t"]),
      rows(
        0,
        numberRows(1, 100).map((r) => [r[0] ?? "", "x"]),
        true,
      ),
    );
    fake.push({
      type: "resultClosed",
      connectionId: "pg",
      resultId: 42,
      message: "Closed after 1 min without scrolling; run the statement again to see more rows",
    });
    expect(screen.getByText(/Closed after 1 min without scrolling/)).toBeInTheDocument();
    expect(screen.getByText("100 rows · 7 ms")).toBeInTheDocument();
  });

  it("explains when loading more fails", async () => {
    const { fake } = await setup();
    fake.queuePages(new Error("this result is closed"));
    fake.push(startRun(["select n from t"]), rows(0, [["1", "a"]], true));
    expect(await screen.findByText(/this result is closed/)).toBeInTheDocument();
    expect(screen.getByText("1 row · 7 ms")).toBeInTheDocument();
  });

  it("shows one tab per statement, errors and non-query results", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["select n, name from t", "update t set n = 2", "select * frm t"]),
      rows(0, [["1", "a"]]),
      {
        type: "statementFinished",
        runId: 1,
        index: 1,
        elapsedMs: 3,
        result: {
          type: "ok",
          outcome: { type: "done", command: "UPDATE", rowsAffected: 1 },
          resultId: null,
        },
      },
      {
        type: "statementFinished",
        runId: 1,
        index: 2,
        elapsedMs: 1,
        result: { type: "error", message: 'syntax error at or near "frm"' },
      },
      { type: "runFinished", runId: 1, status: "failed" },
    );
    const tabs = screen.getAllByRole("tab");
    expect(tabs.map((t) => t.textContent)).toEqual([
      "1: select n, name from t",
      "2: update t set n = 2",
      "3: select * frm t",
    ]);
    expect(tabs[2]).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("alert")).toHaveTextContent('syntax error at or near "frm"');
    await userEvent.click(tabs[1] as HTMLElement);
    expect(screen.getAllByText("UPDATE: 1 row affected · 3 ms").length).toBeGreaterThan(0);
    await userEvent.click(tabs[0] as HTMLElement);
    expect(screen.getByRole("table")).toBeInTheDocument();
  });

  it("follows the active buffer", async () => {
    const fake = fakeResultsSource();
    const { rerender } = render(<Harness source={fake.source} active={FILE} />);
    await screen.findByText("Run a query to see results");
    fake.push(startRun(["select 1"]), rows(0, [["1", "one"]]));
    fake.push(startRun(["select 2"], 2, "/w/other.sql"), rows(0, [["2", "two"]], false, 2));
    expect(screen.getByText("one")).toBeInTheDocument();
    rerender(
      <Harness source={fake.source} active={{ path: "/w/other.sql", connectionId: "pg" }} />,
    );
    expect(screen.getByText("two")).toBeInTheDocument();
    rerender(<Harness source={fake.source} active={{ path: "/w/none.sql", connectionId: null }} />);
    expect(screen.getByText("Run a query to see results")).toBeInTheDocument();
  });

  it("shows why a run did not start", async () => {
    const { fake } = await setup();
    fake.push({
      type: "runRejected",
      path: FILE.path,
      connectionId: "pg",
      message: "Cannot connect to pg: refused",
    });
    expect(screen.getByRole("alert")).toHaveTextContent("Cannot connect to pg: refused");
  });

  it("keeps a running query when another run is rejected and shows a passing notice", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select 1"]), { type: "statementStarted", runId: 1, index: 0 });
    vi.useFakeTimers();
    try {
      const rejected: QueryEvent = {
        type: "runRejected",
        path: FILE.path,
        connectionId: "pg",
        message: "A query is already running on pg; cancel it first",
      };
      fake.push(rejected);
      expect(screen.getByRole("status")).toHaveTextContent("already running on pg");
      expect(screen.getAllByRole("button", { name: "Cancel query" }).length).toBeGreaterThan(0);
      act(() => vi.advanceTimersByTime(REJECTION_NOTICE_MS));
      expect(screen.queryByRole("status")).not.toBeInTheDocument();
      fake.push(rejected);
      fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
      expect(screen.queryByRole("status")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
    // The run's rows still arrive.
    fake.push(rows(0, [["1", "a"]]), { type: "runFinished", runId: 1, status: "completed" });
    expect(screen.getByText("1 row · 7 ms")).toBeInTheDocument();
  });

  it("unsubscribes on unmount and ignores late subscriptions", async () => {
    const { fake, view } = await setup();
    view.unmount();
    expect(fake.unsubscribedCount()).toBe(1);

    let resolve: ((unlisten: () => void) => void) | undefined;
    let late = 0;
    const slow = fakeResultsSource();
    slow.source.subscribe = () =>
      new Promise((r) => {
        resolve = r;
      });
    const second = render(<Harness source={slow.source} active={FILE} />);
    second.unmount();
    resolve?.(() => {
      late += 1;
    });
    await Promise.resolve();
    expect(late).toBe(1);
  });

  it("resizes columns by dragging and fits them on double-click", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select n, name from t"]), rows(0, [["1", "Ada"]]));
    const header = () => (screen.getByRole("table").querySelector("thead tr") as HTMLElement).style;
    const before = header().gridTemplateColumns;
    const grip = screen.getByTestId("resize-1");
    fireEvent.pointerDown(grip, { clientX: 100, pointerId: 1 });
    fireEvent.pointerMove(grip, { clientX: 250, pointerId: 1 });
    fireEvent.pointerUp(grip, { clientX: 250, pointerId: 1 });
    const widened = header().gridTemplateColumns;
    expect(widened).not.toBe(before);
    expect(widened.split(" ")[2]).toBe(
      `${Number.parseInt(before.split(" ")[2] ?? "0", 10) + 150}px`,
    );
    // Moving after release changes nothing.
    fireEvent.pointerMove(grip, { clientX: 900, pointerId: 1 });
    expect(header().gridTemplateColumns).toBe(widened);
    fireEvent.doubleClick(grip);
    expect(header().gridTemplateColumns).toBe(before);
  });

  it("selects rows and shows their details with formatted JSON", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select id, doc from t"]), {
      type: "statementFinished",
      runId: 1,
      index: 0,
      elapsedMs: 2,
      result: {
        type: "ok",
        outcome: {
          type: "rows",
          columns: [NUMBER_COLUMN, { name: "doc", dataType: "jsonb", kind: "json" }],
          page: {
            rows: [
              ["1", '{"a": 1}'],
              ["2", null],
              ["3", '{"b": [true]}'],
            ],
            more: false,
          },
        },
        resultId: null,
      },
    });
    const dataRows = () => screen.getAllByRole("row").slice(1);
    await userEvent.click(dataRows()[0] as HTMLElement);
    expect(dataRows()[0]).toHaveAttribute("aria-selected", "true");
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();

    // Keyboard: down, Enter opens the detail view.
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    fireEvent.keyDown(grid, { key: "ArrowDown" });
    expect(dataRows()[1]).toHaveAttribute("aria-selected", "true");
    fireEvent.keyDown(grid, { key: "Enter" });
    const detail = screen.getByRole("complementary", { name: "Row 2" });
    expect(detail).toHaveTextContent("NULL");
    expect(detail).toHaveTextContent("jsonb");

    // Double-click another row: its JSON is indented.
    fireEvent.doubleClick(dataRows()[2] as HTMLElement);
    const third = screen.getByRole("complementary", { name: "Row 3" });
    expect(third.querySelector('[data-kind="json"]')?.textContent).toBe(
      '{\n  "b": [\n    true\n  ]\n}',
    );
    fireEvent.keyDown(grid, { key: "End" });
    fireEvent.keyDown(grid, { key: "Home" });
    expect(screen.getByRole("complementary", { name: "Row 1" })).toBeInTheDocument();
    fireEvent.keyDown(grid, { key: "ArrowUp" });
    fireEvent.keyDown(grid, { key: "x" });

    // Escape closes it, so does the close button.
    fireEvent.keyDown(grid, { key: "Escape" });
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    fireEvent.keyDown(grid, { key: "Enter" });
    await userEvent.click(screen.getByRole("button", { name: "Close row details" }));
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    expect(grid).toHaveFocus();
  });

  it("ignores row keys in an empty result", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select 1 where false"]), rows(0, []));
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    fireEvent.keyDown(grid, { key: "ArrowDown" });
    fireEvent.keyDown(grid, { key: "Enter" });
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
  });

  it("offers a prominent cancel button with the elapsed time while running", async () => {
    const { fake } = await setup();
    vi.useFakeTimers();
    try {
      fake.push(startRun(["select pg_sleep(60)"]), {
        type: "statementStarted",
        runId: 1,
        index: 0,
      });
      expect(screen.getByText("Running… 0 ms")).toBeInTheDocument();
      act(() => {
        vi.advanceTimersByTime(3000);
      });
      expect(screen.getByText("Running… 3.00 s")).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "Cancel query" }));
      expect(fake.cancels).toEqual(["pg"]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("counts the running time from the statement's start across buffer and tab switches", async () => {
    const fake = fakeResultsSource();
    const view = render(<Harness source={fake.source} active={FILE} />);
    await screen.findByText("Run a query to see results");
    vi.useFakeTimers();
    try {
      fake.push(startRun(["select 1", "select pg_sleep(100)"]), rows(0, [["1", "a"]]), {
        type: "statementStarted",
        runId: 1,
        index: 1,
      });
      act(() => {
        vi.advanceTimersByTime(30_000);
      });
      expect(screen.getByText("Running… 30.00 s")).toBeInTheDocument();
      // Another buffer and back: the time goes on from the start.
      view.rerender(
        <Harness source={fake.source} active={{ path: "/w/other.sql", connectionId: "pg" }} />,
      );
      expect(screen.queryByText(/Running…/)).not.toBeInTheDocument();
      act(() => {
        vi.advanceTimersByTime(5_000);
      });
      view.rerender(<Harness source={fake.source} active={FILE} />);
      expect(screen.getByText("Running… 35.00 s")).toBeInTheDocument();
      // Another statement tab and back.
      fireEvent.click(screen.getByRole("tab", { name: /^1:/ }));
      expect(screen.queryByText(/Running… \d/)).not.toBeInTheDocument();
      act(() => {
        vi.advanceTimersByTime(2_000);
      });
      fireEvent.click(screen.getByRole("tab", { name: /^2:/ }));
      expect(screen.getByText("Running… 37.00 s")).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("resizes the row-number column in the header and body after horizontal scrolling", async () => {
    const { fake } = await setup();
    const viewport = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(200);
    try {
      fake.push(startRun(["select n, name from t"]), rows(0, [["1", "Ada"]]));
    } finally {
      viewport.mockRestore();
    }
    const table = screen.getByRole("table");
    const grid = table.parentElement as HTMLElement;
    grid.scrollLeft = 80;
    fireEvent.scroll(grid);

    const header = screen.getByRole("columnheader", { name: "Row number" }).parentElement;
    const row = screen.getByRole("rowheader", { name: "1" }).parentElement;
    const numberWidth = (element: HTMLElement | null) =>
      element?.style.gridTemplateColumns.split(" ")[0];
    const before = numberWidth(header) ?? "0";
    const grip = screen.getByTestId("resize-number");
    fireEvent.pointerDown(grip, { clientX: 10, pointerId: 1 });
    fireEvent.pointerMove(grip, { clientX: 40, pointerId: 1 });
    const resized = `${Number.parseInt(before, 10) + 30}px`;
    expect(numberWidth(header)).toBe(resized);
    expect(numberWidth(row)).toBe(resized);
    fireEvent.pointerMove(grip, { clientX: 300, pointerId: 1 });
    fireEvent.pointerUp(grip, { clientX: 300, pointerId: 1 });
    expect(numberWidth(header)).toBe("100px");
    expect(numberWidth(row)).toBe("100px");
    fireEvent.doubleClick(grip);
    expect(numberWidth(header)).toBe(before);
    expect(numberWidth(row)).toBe(before);
  });

  it.each(["success", "failure"])("ignores an old page %s after sorting", async (outcome) => {
    const { fake } = await setup();
    const page = deferred<Page>();
    const fetch = vi.spyOn(fake.source, "fetch").mockReturnValueOnce(page.promise);
    fake.push(startRun(["select n from t"]), rows(0, numberRows(1, 30), true), {
      type: "runFinished",
      runId: 1,
      status: "completed",
    });
    expect(fetch).toHaveBeenCalledWith("pg", 42);
    fake.queueSorts({
      outcome: {
        type: "rows",
        columns: [NUMBER_COLUMN, TEXT_COLUMN],
        page: { rows: numberRows(1, 200), more: true },
      },
      resultId: 43,
      elapsedMs: 3,
    });
    await userEvent.click(screen.getByRole("columnheader", { name: "n" }));
    const summary = "200 rows loaded, more available · 3 ms";
    await screen.findByText(summary);
    await act(async () => {
      if (outcome === "success") page.resolve({ rows: [["old"]], more: false });
      else page.reject("closed");
    });
    expect(screen.getByText(summary)).toBeInTheDocument();
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    grid.scrollTop = 160 * 22;
    await act(async () => {
      fireEvent.scroll(grid);
    });
    expect(fetch).toHaveBeenLastCalledWith("pg", 43);
  });

  it("sorts by re-running when a header is clicked", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["select n, name from t"]),
      rows(0, [
        ["1", "a"],
        ["2", "b"],
      ]),
      {
        type: "runFinished",
        runId: 1,
        status: "completed",
      },
    );
    fake.queueSorts(
      {
        outcome: {
          type: "rows",
          columns: [NUMBER_COLUMN, TEXT_COLUMN],
          page: {
            rows: [
              ["2", "b"],
              ["1", "a"],
            ],
            more: false,
          },
        },
        resultId: null,
        elapsedMs: 3,
      },
      new Error("A query is already running on pg; cancel it first"),
    );
    await userEvent.click(screen.getByRole("columnheader", { name: "n" }));
    await screen.findByText("2 rows · 3 ms");
    // The statement is referred to by run and index; the backend holds its SQL.
    expect(fake.sorts).toEqual([{ runId: 1, index: 0, column: 0, descending: false }]);
    const n = screen.getByRole("columnheader", { name: "n" });
    expect(n).toHaveAttribute("aria-sort", "ascending");
    expect(n.querySelector("svg.tabler-icon-arrow-up")).toHaveAttribute("aria-hidden", "true");
    expect(screen.getAllByRole("cell").map((c) => c.textContent)).toEqual(["2", "b", "1", "a"]);
    // A failed sort keeps the rows and says why.
    await userEvent.click(screen.getByRole("columnheader", { name: "n" }));
    expect(await screen.findByText(/already running/)).toBeInTheDocument();
    expect(screen.getAllByRole("cell")).toHaveLength(4);
    expect(fake.sorts[1]).toMatchObject({ column: 0, descending: true });
    // Clicking the resize grip does not sort.
    await userEvent.click(screen.getByTestId("resize-1"));
    expect(fake.sorts).toHaveLength(2);
  });

  it("moves a cell cursor with vim keys and opens the row", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["select n, name from t"]),
      rows(0, [
        ["1", "a"],
        ["2", "b"],
      ]),
    );
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    fireEvent.keyDown(grid, { key: "j" });
    fireEvent.keyDown(grid, { key: "l" });
    const cursor = () => screen.getByRole("table").querySelector("[data-cursor]")?.textContent;
    expect(cursor()).toBe("a");
    fireEvent.keyDown(grid, { key: "j" });
    expect(cursor()).toBe("b");
    fireEvent.keyDown(grid, { key: "g" });
    fireEvent.keyDown(grid, { key: "g" });
    fireEvent.keyDown(grid, { key: "0" });
    expect(cursor()).toBe("1");
    fireEvent.keyDown(grid, { key: "o" });
    expect(screen.getByRole("complementary", { name: "Row 1" })).toBeInTheDocument();
    // Hover keeps the cursor and open detail on the first row.
    await userEvent.hover(screen.getByText("b"));
    expect(cursor()).toBe("1");
    expect(screen.getByRole("complementary", { name: "Row 1" })).toBeInTheDocument();
    // Clicking a cell moves the cursor there.
    fireEvent.click(screen.getByText("b"));
    expect(cursor()).toBe("b");
  });

  it("reorders columns by dragging headers", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select n, name from t"]), rows(0, [["1", "a"]]));
    const headers = () => screen.getAllByRole("columnheader").map((h) => h.textContent);
    expect(headers()).toEqual(["", "n", "name"]);
    fireEvent.dragStart(screen.getByRole("columnheader", { name: "name" }));
    fireEvent.dragOver(screen.getByRole("columnheader", { name: "n" }));
    fireEvent.drop(screen.getByRole("columnheader", { name: "n" }));
    expect(headers()).toEqual(["", "name", "n"]);
    expect(screen.getAllByRole("cell").map((c) => c.textContent)).toEqual(["a", "1"]);
    // A drop without a drag changes nothing.
    fireEvent.drop(screen.getByRole("columnheader", { name: "n" }));
    expect(headers()).toEqual(["", "name", "n"]);
  });

  it("extends from the first corner on repeated Shift-clicks and after dragging", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["select n, name from t"]),
      rows(0, [
        ["1", "a"],
        ["2", "b"],
        ["3", "c"],
      ]),
    );
    const one = screen.getByText("1", { selector: "td" });
    const b = screen.getByText("b");
    const c = screen.getByText("c");
    fireEvent.click(b, { shiftKey: true });
    expect(screen.getByText("1 cell selected")).toBeInTheDocument();
    fireEvent.click(one, { shiftKey: true });
    expect(screen.getByText("2 rows × 2 columns selected")).toBeInTheDocument();
    fireEvent.click(c, { shiftKey: true });
    expect(one).not.toHaveAttribute("data-selected");
    await userEvent.click(screen.getByRole("button", { name: "Copy" }));
    expect(fake.copied[0]).toMatchObject({ columns: [TEXT_COLUMN], rows: [["b"], ["c"]] });
    await userEvent.pointer([
      { target: c, keys: "[MouseLeft>]" },
      { target: one },
      { keys: "[/MouseLeft]" },
    ]);
    fireEvent.click(b, { shiftKey: true });
    expect(c).toHaveAttribute("data-selected");
    expect(one).not.toHaveAttribute("data-selected");
    fireEvent.click(c, { shiftKey: true });
    expect(screen.getByText("1 cell selected")).toBeInTheDocument();
  });

  it("keeps a single-column drag across virtual rows and stops on release outside", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select n, name from t"]), rows(0, numberRows(1, 200)));
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    const cell = (n: number) => screen.getByText(String(n), { selector: "td" });
    fireEvent.mouseDown(cell(2), { button: 0 });
    fireEvent.mouseOver(cell(4), { buttons: 1 });
    fireEvent.mouseUp(document.body);
    fireEvent.mouseOver(cell(6), { buttons: 1 });
    expect(screen.getByText("3 rows × 1 column selected")).toBeInTheDocument();
    grid.scrollTop = 100 * 22;
    fireEvent.scroll(grid);
    expect(screen.queryByText("2", { selector: "td" })).toBeNull();
    fireEvent.keyDown(grid, { key: "y" });
    expect(fake.copied[0]).toMatchObject({ columns: [NUMBER_COLUMN], rows: [["2"], ["3"], ["4"]] });
    grid.scrollTop = 0;
    fireEvent.scroll(grid);
    expect(cell(3)).toHaveAttribute("data-selected");
    await userEvent.click(cell(4));
    expect(cell(3)).not.toHaveAttribute("data-selected");
    expect(screen.getByText("1 cell selected")).toBeInTheDocument();
  });

  it("copies a cell's value, selected rows and ctrl-selected columns", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["select n, name from t"]),
      rows(0, [
        ["1", "a"],
        ["2", null],
        ["3", "c"],
      ]),
      {
        type: "runFinished",
        runId: 1,
        status: "completed",
      },
    );
    const copy = screen.getByRole("button", { name: "Copy" });
    expect(copy).toBeDisabled();
    // A single cell: its plain value.
    await userEvent.click(screen.getByText("a"));
    expect(screen.getByText("1 cell selected")).toBeInTheDocument();
    await userEvent.click(copy);
    expect(fake.copied).toEqual([{ type: "text", text: "a" }]);
    expect(await screen.findByText("Copied")).toBeInTheDocument();
    // Rows by their numbers (shift extends), in the copy format.
    const numbers = () => screen.getAllByRole("rowheader");
    await userEvent.click(numbers()[0] as HTMLElement);
    fireEvent.click(numbers()[1] as HTMLElement, { shiftKey: true });
    expect(screen.getByText("2 rows selected")).toBeInTheDocument();
    const grid = screen.getByRole("table").parentElement as HTMLElement;
    fireEvent.keyDown(grid, { key: "y" });
    expect(fake.copied[1]).toEqual({
      type: "rows",
      format: "tsv",
      header: true,
      columns: [NUMBER_COLUMN, TEXT_COLUMN],
      rows: [
        ["1", "a"],
        ["2", null],
      ],
    });
    // Ctrl-click on a header selects the column instead of sorting.
    fireEvent.click(screen.getByRole("columnheader", { name: "name" }), { ctrlKey: true });
    expect(fake.sorts).toEqual([]);
    expect(screen.getByText("1 column selected")).toBeInTheDocument();
    fireEvent.keyDown(grid, { key: "c", ctrlKey: true });
    expect(fake.copied[2]).toMatchObject({ columns: [TEXT_COLUMN], rows: [["a"], [null], ["c"]] });
    // Shift+J extends a row selection from the cursor.
    await userEvent.click(screen.getByText("1", { selector: "td" }));
    fireEvent.keyDown(grid, { key: "J" });
    fireEvent.keyDown(grid, { key: "J" });
    expect(screen.getByText("3 rows selected")).toBeInTheDocument();
    fireEvent.keyDown(grid, { key: "ArrowUp", shiftKey: true });
    expect(screen.getByText("2 rows selected")).toBeInTheDocument();
  });

  it.each(["load", "save"])(
    "keeps the latest copy choice after a late settings %s",
    async (late) => {
      const fake = fakeResultsSource();
      const pending = deferred<ResultSettings>();
      if (late === "load") {
        fake.source.getSettings = () => pending.promise;
      } else {
        const save = fake.source.setSettings;
        vi.spyOn(fake.source, "setSettings").mockImplementationOnce((change) => {
          // Persist the first change immediately, delaying only its reply.
          void save(change);
          return pending.promise;
        });
      }
      render(<Harness source={fake.source} active={FILE} />);
      fake.push(startRun(["select n from t"]), rows(0, [["1", "a"]]));
      const format = screen.getByRole("combobox", { name: "Copy format" });
      const header = screen.getByRole("checkbox", { name: "Header row" });
      await userEvent.selectOptions(format, "csv");
      if (late === "save") await userEvent.click(header);
      await act(async () =>
        pending.resolve({ copyFormat: late === "load" ? "tsv" : "csv", header: true }),
      );
      expect(format).toHaveValue("csv");
      expect(header).toHaveProperty("checked", late === "load");
      await userEvent.click(screen.getAllByRole("rowheader")[0] as HTMLElement);
      await userEvent.click(screen.getByRole("button", { name: "Copy" }));
      expect(fake.copied[0]).toMatchObject({ format: "csv", header: late === "load" });
    },
  );

  it("changes and remembers the copy format and header choice", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select n, name from t"]), rows(0, [["1", "a"]]));
    await userEvent.selectOptions(screen.getByRole("combobox", { name: "Copy format" }), "csv");
    await userEvent.click(screen.getByRole("checkbox", { name: "Header row" }));
    expect(fake.settingChanges).toEqual([{ copyFormat: "csv" }, { header: false }]);
    await userEvent.click(screen.getAllByRole("rowheader")[0] as HTMLElement);
    await userEvent.click(screen.getByRole("button", { name: "Copy" }));
    expect(fake.copied[0]).toMatchObject({ format: "csv", header: false });
  });

  it("exports with progress, can cancel, and reports the result", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select n, name from t"]), rows(0, [["1", "a"]]));
    await userEvent.click(screen.getByRole("button", { name: "CSV" }));
    expect(screen.getByRole("button", { name: "CSV" })).toHaveAttribute(
      "title",
      "Run the statement again and save all rows as CSV",
    );
    expect(fake.exports[0]?.request).toEqual({
      runId: 1,
      index: 0,
      exportId: expect.any(Number),
      format: "csv",
      header: true,
      name: "q",
    });
    act(() => fake.exports[0]?.progress(20_000));
    expect(screen.getByText("Exporting… 20,000 rows")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "JSON" })).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Cancel export" }));
    expect(fake.exportCancels).toHaveLength(1);
    await fake.finishExport(new Error("Export cancelled"));
    expect(screen.getByText("Error: Export cancelled")).toBeInTheDocument();
    // A finished export, and one whose save dialog was cancelled.
    await userEvent.click(screen.getByRole("button", { name: "TSV" }));
    await fake.finishExport({ rows: 25_001, elapsedMs: 900, path: "/tmp/q.tsv" });
    expect(screen.getByText("Exported 25,001 rows to /tmp/q.tsv")).toBeInTheDocument();
    // Progress that arrives after the end must not bring the indicator back.
    act(() => fake.exports[1]?.progress(25_001));
    expect(screen.queryByRole("button", { name: "Cancel export" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "JSON" }));
    await fake.finishExport(null);
    expect(screen.queryByText(/Exporting/)).not.toBeInTheDocument();
  });

  it("keeps an export's progress, Cancel and outcome across tabs and buffers", async () => {
    const { fake, view } = await setup();
    fake.push(
      startRun(["select n, name from t", "select n, name from u"]),
      rows(0, [["1", "a"]]),
      rows(1, [["2", "b"]]),
      { type: "runFinished", runId: 1, status: "completed" },
    );
    // The last result set is shown; export it, then look at the other statement.
    await userEvent.click(screen.getByRole("button", { name: "CSV" }));
    act(() => fake.exports[0]?.progress(500));
    await userEvent.click(screen.getByRole("tab", { name: /^1:/ }));
    expect(screen.queryByText(/Exporting/)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "CSV" })).toBeEnabled();
    // Another buffer and back.
    view.rerender(
      <Harness source={fake.source} active={{ path: "/w/other.sql", connectionId: "pg" }} />,
    );
    view.rerender(<Harness source={fake.source} active={FILE} />);
    await userEvent.click(screen.getByRole("tab", { name: /^2:/ }));
    expect(screen.getByText("Exporting… 500 rows")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "CSV" })).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Cancel export" }));
    expect(fake.exportCancels).toEqual([fake.exports[0]?.request.exportId]);
    // It ends while another tab is shown; the outcome waits for its statement.
    await userEvent.click(screen.getByRole("tab", { name: /^1:/ }));
    await fake.finishExport({ rows: 500, elapsedMs: 9, path: "/tmp/q.csv" });
    expect(screen.queryByText(/Exported/)).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("tab", { name: /^2:/ }));
    expect(screen.getByText("Exported 500 rows to /tmp/q.csv")).toBeInTheDocument();
    // Selecting rows replaces it with the selection.
    await userEvent.click(screen.getAllByRole("rowheader")[0] as HTMLElement);
    expect(screen.queryByText(/Exported/)).not.toBeInTheDocument();
    expect(screen.getByText("1 row selected")).toBeInTheDocument();
  });

  it("neither sorts nor exports statements that change data", async () => {
    const { fake } = await setup();
    fake.push(startRun(["update t set n = n + 1 returning n, name"]), rows(0, [["2", "a"]]), {
      type: "runFinished",
      runId: 1,
      status: "completed",
    });
    for (const format of ["TSV", "CSV", "JSON"]) {
      const button = screen.getByRole("button", { name: format });
      expect(button).toBeDisabled();
      expect(button).toHaveAttribute("title", NOT_EXPORTED);
    }
    const header = screen.getByRole("columnheader", { name: "n" });
    expect(header).not.toHaveAttribute("data-sortable");
    await userEvent.click(header);
    expect(fake.sorts).toEqual([]);
    // Copying the loaded rows still works.
    await userEvent.click(screen.getAllByRole("rowheader")[0] as HTMLElement);
    expect(screen.getByRole("button", { name: "Copy" })).toBeEnabled();
  });

  it("names the sort in the export button's title", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select n, name from t"]), rows(0, [["1", "a"]]));
    fake.queueSorts({
      outcome: {
        type: "rows",
        columns: [NUMBER_COLUMN, TEXT_COLUMN],
        page: { rows: [["1", "a"]], more: false },
      },
      resultId: null,
      elapsedMs: 1,
    });
    await userEvent.click(screen.getByRole("columnheader", { name: "n" }));
    await screen.findByText(/1 row/);
    expect(screen.getByRole("button", { name: "TSV" })).toHaveAttribute(
      "title",
      "Run the statement again (sorted) and save all rows as TSV",
    );
  });

  it("offers Cancel query in the toolbar while the run goes on", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select 1", "select pg_sleep(10)"]), rows(0, [["1", "a"]]), {
      type: "statementStarted",
      runId: 1,
      index: 1,
    });
    await userEvent.click(screen.getByRole("tab", { name: /1: select 1/ }));
    const toolbar = screen.getByRole("toolbar", { name: "Result actions" });
    await userEvent.click(within(toolbar).getByRole("button", { name: "Cancel query" }));
    expect(fake.cancels).toEqual(["pg"]);
  });

  it("shows a captured plan in its own tab instead of a grid", async () => {
    const { fake } = await setup();
    const plan = {
      raw: "[]",
      warning: null,
      planningMs: null,
      executionMs: null,
      nodes: [
        {
          parent: null,
          operation: "Seq Scan on t",
          details: "",
          timeMs: null,
          cost: "1.5",
          estimated: "10",
          actual: null,
          loops: null,
        },
      ],
    };
    fake.push(startRun(["select n from t"]), {
      type: "statementFinished",
      runId: 1,
      index: 0,
      elapsedMs: 3,
      result: { type: "plan", plan },
    });
    // One statement, yet a tab: it names what the pane shows.
    expect(await screen.findByRole("tab", { name: "Execution Plan" })).toBeInTheDocument();
    expect(screen.getByRole("tree")).toBeInTheDocument();
    expect(within(screen.getByRole("tree")).getByText("Seq Scan on t")).toBeInTheDocument();
    expect(screen.queryByRole("grid")).toBeNull();
  });

  it("names exports after the SQL file", () => {
    expect(exportName("/w/connections/pg/sql/orders.sql")).toBe("orders");
    expect(exportName("C:\\w\\Report.SQL")).toBe("Report");
    expect(exportName(null)).toBe("result");
  });

  describe("editing cells", () => {
    const KEY = "Identifies the row (primary key); not edited";

    async function editable() {
      const { fake } = await setup();
      fake.setEditability({ type: "editable", table: "public.t", locked: [KEY, null] });
      fake.push(
        startRun(["select n, name from t"]),
        rows(0, [
          ["1", "a"],
          ["2", "b"],
        ]),
        { type: "runFinished", runId: 1, status: "completed" },
      );
      await screen.findByText("Editable");
      const grid = screen.getByRole("table").parentElement as HTMLElement;
      return { fake, grid };
    }

    const texts = () => screen.getAllByRole("cell").map((c) => c.textContent);

    it("opens cell actions from the cursor and keeps the selected range and focus", async () => {
      const { grid } = await editable();
      fireEvent.click(screen.getByText("1", { selector: "td" }));
      fireEvent.click(screen.getByText("b"), { shiftKey: true });
      grid.focus();
      expect(fireEvent.keyDown(grid, { key: "/" })).toBe(true);
      expect(grid).toHaveFocus();
      await userEvent.keyboard("?");
      const dialog = screen.getByRole("dialog", { name: "Result grid shortcuts" });
      expect(dialog).toHaveTextContent("Shift+F10");
      expect(dialog).not.toHaveTextContent("/");
      await userEvent.keyboard("{Escape}");
      expect(grid).toHaveFocus();
      for (const key of ["m", "{Shift>}{F10}{/Shift}", "{ContextMenu}"]) {
        await userEvent.keyboard(key);
        expect(screen.getAllByRole("menuitem").map((i) => i.textContent)).toEqual([
          "Edit cell (i)",
          "Set NULL (x)",
          "Show row (o)",
        ]);
        await userEvent.keyboard("{Escape}");
        expect(grid).toHaveFocus();
        expect(screen.getByText("2 rows × 2 columns selected")).toBeInTheDocument();
        expect(screen.getByText("b")).toHaveAttribute("data-cursor");
      }
      await userEvent.keyboard("m{ArrowDown}{Enter}");
      expect(screen.getByText("NULL")).toHaveAttribute("data-cursor");
      await userEvent.keyboard("i?m/j");
      expect(screen.getByRole("textbox")).toHaveValue("?m/j");
    });

    it("copies a reverse drag with pending edits from the keyboard and toolbar", async () => {
      const { fake, grid } = await editable();
      fireEvent.doubleClick(screen.getByText("a"));
      await userEvent.keyboard("Ada{Enter}");
      const end = screen.getByText("1", { selector: "td" });
      await userEvent.pointer([
        { target: screen.getByText("b"), keys: "[MouseLeft>]" },
        { target: end },
        { keys: "[/MouseLeft]" },
      ]);
      expect(screen.getByText("2 rows × 2 columns selected")).toBeInTheDocument();
      for (const cell of screen.getAllByRole("cell")) expect(cell).toHaveAttribute("data-selected");
      await userEvent.selectOptions(screen.getByRole("combobox", { name: "Copy format" }), "csv");
      fireEvent.keyDown(grid, { key: "c", ctrlKey: true });
      await userEvent.click(screen.getByRole("button", { name: "Copy" }));
      const expected = {
        type: "rows",
        format: "csv",
        header: true,
        columns: [NUMBER_COLUMN, TEXT_COLUMN],
        rows: [
          ["1", "Ada"],
          ["2", "b"],
        ],
      };
      expect(fake.copied).toEqual([expected, expected]);
    });

    it("keeps an inline draft when scrolling away and back", async () => {
      const { fake } = await setup();
      fake.setEditability({ type: "editable", table: "public.t", locked: [KEY, null] });
      fake.push(
        startRun(["select n, name from t"]),
        rows(
          0,
          numberRows(1, 1000).map(([n]) => [n ?? "", "name"]),
        ),
        { type: "runFinished", runId: 1, status: "completed" },
      );
      await screen.findByText("Editable");
      const grid = screen.getByRole("table").parentElement as HTMLElement;
      fireEvent.doubleClick(screen.getAllByText("name", { selector: "td" })[0] as HTMLElement);
      const input = screen.getByRole("textbox", { name: "New value of name" });
      fireEvent.change(input, { target: { value: "draft" } });
      grid.scrollTop = 11000;
      fireEvent.scroll(grid);
      expect(screen.queryByText("2", { selector: 'th[scope="row"]' })).toBeNull();
      expect(input).toHaveFocus();
      grid.scrollTop = 0;
      fireEvent.scroll(grid);
      expect(input).toHaveValue("draft");
      fireEvent.keyDown(input, { key: "Enter" });
      expect(screen.getByText("draft")).toHaveAttribute("data-edited");
    });

    it("edits a cell inline, saves through the editor and runs the statement again", async () => {
      const { fake, grid } = await editable();
      expect(fake.editabilityAsked).toEqual([{ runId: 1, index: 0 }]);
      fireEvent.keyDown(grid, { key: "j" });
      fireEvent.keyDown(grid, { key: "l" });
      grid.scrollLeft = 1000;
      fireEvent.scroll(grid);
      fireEvent.keyDown(grid, { key: "i" });
      const input = screen.getByRole("textbox", { name: "New value of name" });
      expect(grid.scrollLeft).toBeLessThan(1000);
      expect(input).toHaveValue("a");
      await userEvent.clear(input);
      await userEvent.type(input, "Ada{Enter}");
      expect(texts()).toEqual(["1", "Ada", "2", "b"]);
      expect(screen.getByText("Ada")).toHaveAttribute("data-edited");
      expect(screen.getByText("Ada")).toHaveAttribute("title", "Changed (was a)");
      expect(screen.getByText("1 changed cell")).toBeInTheDocument();
      // Sorting would lose the changes: not offered meanwhile.
      await userEvent.click(screen.getByRole("columnheader", { name: "n" }));
      expect(fake.sorts).toEqual([]);
      const focused = vi.fn();
      window.addEventListener(FOCUS_EDITOR_EVENT, focused);
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(fake.previews).toEqual([
        {
          runId: 1,
          index: 0,
          edits: [{ row: 0, original: ["1", "a"], changes: [{ column: 1, value: "Ada" }] }],
        },
      ]);
      await vi.waitFor(() => expect(focused).toHaveBeenCalled());
      window.removeEventListener(FOCUS_EDITOR_EVENT, focused);
      expect(screen.getByText("Review the changes in the editor")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
      fake.queueSorts({
        outcome: {
          type: "rows",
          columns: [NUMBER_COLUMN, TEXT_COLUMN],
          page: {
            rows: [
              ["1", "Ada"],
              ["2", "b"],
            ],
            more: false,
          },
        },
        resultId: null,
        elapsedMs: 2,
      });
      fake.push({
        type: "editsApplied",
        id: 1,
        committed: true,
        runId: 1,
        index: 0,
        message: "pg: saved 1 row of public.t",
      });
      expect(await screen.findByText("2 rows · 2 ms")).toBeInTheDocument();
      expect(fake.sorts).toEqual([{ runId: 1, index: 0, column: null, descending: false }]);
      expect(screen.getByText("pg: saved 1 row of public.t")).toBeInTheDocument();
      expect(screen.getByText("Ada")).not.toHaveAttribute("data-edited");
      expect(screen.getByText("Editable")).toBeInTheDocument();
    });

    it("copies and shows the edited values, not the loaded ones (#150)", async () => {
      const { fake, grid } = await editable();
      fireEvent.keyDown(grid, { key: "l" });
      fireEvent.keyDown(grid, { key: "i" });
      fireEvent.change(screen.getByRole("textbox"), { target: { value: "Ada" } });
      fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" });
      fireEvent.keyDown(grid, { key: "j" });
      fireEvent.keyDown(grid, { key: "x" });
      expect(texts()).toEqual(["1", "Ada", "2", "NULL"]);
      // The cursor cell: `y` and the toolbar's Copy.
      fireEvent.keyDown(grid, { key: "k" });
      await userEvent.click(screen.getByText("Ada"));
      fireEvent.keyDown(grid, { key: "y" });
      expect(fake.copied[0]).toEqual({ type: "text", text: "Ada" });
      await userEvent.click(screen.getByRole("button", { name: "Copy" }));
      expect(fake.copied[1]).toEqual({ type: "text", text: "Ada" });
      // Rows and columns.
      const numbers = () => screen.getAllByRole("rowheader");
      await userEvent.click(numbers()[0] as HTMLElement);
      fireEvent.click(numbers()[1] as HTMLElement, { shiftKey: true });
      fireEvent.keyDown(grid, { key: "y" });
      expect(fake.copied[2]).toMatchObject({
        rows: [
          ["1", "Ada"],
          ["2", null],
        ],
      });
      fireEvent.click(screen.getByRole("columnheader", { name: "name" }), { ctrlKey: true });
      fireEvent.keyDown(grid, { key: "c", ctrlKey: true });
      expect(fake.copied[3]).toMatchObject({ columns: [TEXT_COLUMN], rows: [["Ada"], [null]] });
      // The row detail view.
      await userEvent.click(screen.getByText("Ada"));
      fireEvent.keyDown(grid, { key: "o" });
      const detail = screen.getByRole("complementary", { name: "Row 1" });
      expect(detail).toHaveTextContent("Ada");
      expect(detail).not.toHaveTextContent(/\ba\b/);
    });

    it("sets NULL, reverts, cancels and keeps changes when the preview is aborted", async () => {
      const { fake, grid } = await editable();
      fireEvent.keyDown(grid, { key: "j" });
      fireEvent.keyDown(grid, { key: "l" });
      fireEvent.keyDown(grid, { key: "x" });
      expect(texts()).toEqual(["1", "NULL", "2", "b"]);
      fireEvent.keyDown(grid, { key: "u" });
      expect(texts()).toEqual(["1", "a", "2", "b"]);
      // Escape leaves a cell unchanged; Tab keeps it and moves on.
      fireEvent.keyDown(grid, { key: "i" });
      const input = screen.getByRole("textbox");
      fireEvent.change(input, { target: { value: "zzz" } });
      fireEvent.keyDown(input, { key: "Escape" });
      expect(texts()).toEqual(["1", "a", "2", "b"]);
      fireEvent.keyDown(grid, { key: "j" });
      fireEvent.keyDown(grid, { key: "i" });
      fireEvent.change(screen.getByRole("textbox"), { target: { value: "B" } });
      fireEvent.keyDown(screen.getByRole("textbox"), { key: "Tab", shiftKey: true });
      expect(texts()).toEqual(["1", "a", "2", "B"]);
      expect(grid.querySelector("[data-cursor]")?.textContent).toBe("2");
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      fake.push({ type: "editsAborted", id: 1, runId: 1, index: 0 });
      expect(
        await screen.findByText("Not applied; the changes are still here"),
      ).toBeInTheDocument();
      expect(texts()).toEqual(["1", "a", "2", "B"]);
      await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(texts()).toEqual(["1", "a", "2", "b"]);
      expect(screen.getByText("Editable")).toBeInTheDocument();
      expect(fake.aborts).toEqual([]);
      // Cancel also works while the changes are shown in the editor (and drops them there).
      fireEvent.keyDown(grid, { key: "l" });
      fireEvent.keyDown(grid, { key: "x" });
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(screen.getByText("Review the changes in the editor")).toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(fake.aborts).toEqual([2]);
      expect(texts()).toEqual(["1", "a", "2", "b"]);
      expect(screen.getByText("Editable")).toBeInTheDocument();
    });

    it("leaves an emptied NULL cell NULL", async () => {
      const { fake, grid } = await editable();
      fake.push(
        rows(0, [
          ["1", "a"],
          ["2", null],
        ]),
      );
      fireEvent.keyDown(grid, { key: "j" });
      fireEvent.keyDown(grid, { key: "j" });
      fireEvent.keyDown(grid, { key: "$" });
      fireEvent.keyDown(grid, { key: "i" });
      expect(screen.getByRole("textbox")).toHaveValue("");
      fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" });
      expect(screen.queryByText(/changed cell/)).not.toBeInTheDocument();
      expect(screen.getByText("NULL")).not.toHaveAttribute("data-edited");
      // Typing something is a change.
      fireEvent.keyDown(grid, { key: "i" });
      fireEvent.change(screen.getByRole("textbox"), { target: { value: "c" } });
      fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" });
      expect(screen.getByText("1 changed cell")).toBeInTheDocument();
    });

    it("selects the text on double-click, so typing replaces it; i keeps it", async () => {
      const { grid } = await editable();
      fireEvent.doubleClick(screen.getByText("b"));
      const input = screen.getByRole("textbox") as HTMLTextAreaElement;
      expect([input.selectionStart, input.selectionEnd]).toEqual([0, 1]);
      await userEvent.keyboard("bee{Enter}");
      expect(texts()).toEqual(["1", "a", "2", "bee"]);
      fireEvent.keyDown(grid, { key: "i" });
      const again = screen.getByRole("textbox") as HTMLTextAreaElement;
      expect([again.selectionStart, again.selectionEnd]).toEqual([3, 3]);
      await userEvent.keyboard("s{Enter}");
      expect(texts()).toEqual(["1", "a", "2", "bees"]);
    });

    it("edits on double-click and from the context menu; key cells only open the row", async () => {
      const { grid } = await editable();
      fireEvent.doubleClick(screen.getByText("b"));
      fireEvent.change(screen.getByRole("textbox"), { target: { value: "bee" } });
      fireEvent.blur(screen.getByRole("textbox"));
      expect(texts()).toEqual(["1", "a", "2", "bee"]);
      fireEvent.contextMenu(screen.getByText("bee"));
      await userEvent.click(screen.getByRole("menuitem", { name: "Revert cell (u)" }));
      expect(texts()).toEqual(["1", "a", "2", "b"]);
      fireEvent.contextMenu(screen.getByText("a"));
      await userEvent.click(screen.getByRole("menuitem", { name: "Set NULL (x)" }));
      expect(texts()).toEqual(["1", "NULL", "2", "b"]);
      fireEvent.contextMenu(screen.getByText("b"));
      await userEvent.click(screen.getByRole("menuitem", { name: "Edit cell (i)" }));
      expect(screen.getByRole("textbox")).toHaveValue("b");
      fireEvent.keyDown(screen.getByRole("textbox"), { key: "Escape" });
      fireEvent.contextMenu(screen.getByText("b"));
      await userEvent.click(screen.getByRole("menuitem", { name: "Show row (o)" }));
      expect(screen.getByRole("complementary", { name: "Row 2" })).toBeInTheDocument();
      // The key column is not edited: double-click opens the row, i says why.
      fireEvent.doubleClick(screen.getByText("1", { selector: "td" }));
      expect(screen.getByRole("complementary", { name: "Row 1" })).toBeInTheDocument();
      fireEvent.keyDown(grid, { key: "0" });
      fireEvent.keyDown(grid, { key: "i" });
      expect(screen.getByText(KEY, { selector: `.${styles.toolbarInfo}` })).toBeInTheDocument();
      expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    });

    it("marks the row that failed and says why; a preview that cannot open says so", async () => {
      const { fake, grid } = await editable();
      fireEvent.keyDown(grid, { key: "j" });
      fireEvent.keyDown(grid, { key: "x" });
      fireEvent.keyDown(grid, { key: "l" });
      fireEvent.keyDown(grid, { key: "x" });
      fake.failPreviews(new Error("editor not running"));
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(await screen.findByText("Error: editor not running")).toBeInTheDocument();
      fake.failPreviews(null);
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      fake.push({
        type: "editsFailed",
        id: 2,
        runId: 1,
        index: 0,
        row: 0,
        message: "Nothing saved: row 1 was changed or deleted since it was loaded",
      });
      expect(await screen.findByText(/row 1 was changed or deleted/)).toBeInTheDocument();
      expect(screen.getAllByRole("row")[1]).toHaveAttribute("data-failed");
      expect(screen.getByText("1 changed cell")).toBeInTheDocument();
    });

    /** Changes the name in the first row and saves. */
    async function saveFirst(grid: HTMLElement) {
      fireEvent.click(screen.getAllByRole("cell")[1] as HTMLElement);
      fireEvent.keyDown(grid, { key: "x" });
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
    }

    it("drops edits cancelled while they were being prepared, without showing them", async () => {
      const { fake, grid } = await editable();
      const release = fake.holdPrepare();
      await saveFirst(grid);
      await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(texts()).toEqual(["1", "a", "2", "b"]);
      expect(fake.aborts).toEqual([]);
      await release();
      expect(fake.aborts).toEqual([1]);
      expect(fake.shown).toEqual([]);
      expect(screen.getByText("Editable")).toBeInTheDocument();
      // The next review is its own.
      await saveFirst(grid);
      expect(fake.shown).toEqual([2]);
      fake.push({ type: "editsAborted", id: 1, runId: 1, index: 0 });
      expect(screen.getByText("Review the changes in the editor")).toBeInTheDocument();
    });

    it("drops edits whose result was replaced while they were being prepared", async () => {
      const { fake, grid } = await editable();
      const release = fake.holdPrepare();
      await saveFirst(grid);
      fake.push(startRun(["select 2"], 2));
      await release();
      expect(fake.aborts).toEqual([1]);
      expect(fake.shown).toEqual([]);
    });

    it("cannot cancel edits that are being applied", async () => {
      const { fake, grid } = await editable();
      await saveFirst(grid);
      fake.push({ type: "editsApplying", id: 1, runId: 1, index: 0 });
      expect(screen.getByText("Saving the changes…")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Cancel" })).toBeDisabled();
    });

    it.each([
      {
        outcome: "a failure",
        event: { type: "editsFailed", id: 1, runId: 1, index: 0, row: 0, message: "conflict" },
        shown: "conflict",
      },
      {
        outcome: "a save",
        event: {
          type: "editsApplied",
          id: 1,
          runId: 1,
          index: 0,
          committed: true,
          message: "pg: saved 1 row",
        },
        shown: "pg: saved 1 row",
      },
    ] satisfies { outcome: string; event: QueryEvent; shown: string }[])(
      "shows $outcome instead of why a cell was locked meanwhile",
      async ({ event, shown }) => {
        const { fake, grid } = await editable();
        await saveFirst(grid);
        fake.push({ type: "editsApplying", id: 1, runId: 1, index: 0 });
        fireEvent.click(screen.getByText("b"));
        fireEvent.keyDown(grid, { key: "i" });
        expect(screen.getByText("The changes are being saved")).toBeInTheDocument();
        fake.push(event);
        expect(await screen.findByText(shown)).toBeInTheDocument();
        expect(screen.queryByText("The changes are being saved")).toBeNull();
      },
    );

    it("reloads in the current sort and tells a failed reload from a failed save", async () => {
      const { fake, grid } = await editable();
      const sorted: SingleResult = {
        outcome: {
          type: "rows",
          columns: [NUMBER_COLUMN, TEXT_COLUMN],
          page: { rows: [["1", "a"]], more: false },
        },
        resultId: null,
        elapsedMs: 1,
      };
      fake.queueSorts(sorted, new Error("timeout"));
      await userEvent.click(screen.getByRole("columnheader", { name: "n" }));
      await vi.waitFor(() => expect(texts()).toEqual(["1", "a"]));
      await saveFirst(grid);
      fake.push(
        { type: "editsApplying", id: 1, runId: 1, index: 0 },
        {
          type: "editsApplied",
          id: 1,
          committed: true,
          runId: 1,
          index: 0,
          message: "pg: saved 1 row",
        },
      );
      expect(
        await screen.findByText(/^The changes are saved, but the rows could not be loaded again/),
      ).toHaveTextContent("Error: timeout");
      expect(fake.sorts).toEqual([
        { runId: 1, index: 0, column: 0, descending: false },
        { runId: 1, index: 0, column: 0, descending: false },
      ]);
      expect(screen.getByText("pg: saved 1 row")).toBeInTheDocument();
      expect(grid.querySelector("[data-failed]")).toBeNull();
      expect(screen.getByText("Editable")).toBeInTheDocument();
    });

    it("says why a result cannot be edited", async () => {
      const { fake } = await setup();
      fake.setEditability({ type: "readOnly", reason: "t has no primary key" });
      fake.push(startRun(["select n, name from t"]), rows(0, [["1", "a"]]));
      expect(await screen.findByText("Read-only")).toHaveAttribute("title", "t has no primary key");
      const grid = screen.getByRole("table").parentElement as HTMLElement;
      fireEvent.keyDown(grid, { key: "j" });
      fireEvent.keyDown(grid, { key: "i" });
      expect(
        screen.getByText("t has no primary key", { selector: `.${styles.toolbarInfo}` }),
      ).toBeInTheDocument();
      // No editing menu on read-only results.
      fireEvent.keyDown(grid, { key: "m" });
      expect(screen.queryByRole("menu")).toBeNull();
      await userEvent.click(screen.getByRole("button", { name: "Result grid shortcuts" }));
      expect(screen.getByRole("dialog")).not.toHaveTextContent("Context menu");
      await userEvent.keyboard("{Escape}");
      fireEvent.contextMenu(screen.getByText("a"));
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    });

    it("treats a failed editability question as read-only", async () => {
      const { fake } = await setup();
      fake.setEditability(new Error("connection lost"));
      fake.push(startRun(["select n from t"]), rows(0, [["1", "a"]]));
      expect(await screen.findByText("Read-only")).toHaveAttribute(
        "title",
        "Error: connection lost",
      );
    });
  });
});

describe("Database messages", () => {
  function notice(text: string): QueryEvent {
    return { type: "databaseMessage", runId: 1, severity: "NOTICE", text };
  }

  it("returns from automatically opened messages to rows, unless the user selected Messages", async () => {
    const { fake } = await setup();
    fake.push(startRun(["select 1"]), notice("early"));
    expect(await screen.findByRole("log")).toHaveTextContent("early");
    fake.push(rows(0, [["1", "Ada"]]), { type: "runFinished", runId: 1, status: "completed" });
    expect(screen.getByRole("table")).toBeInTheDocument();
    fake.push(startRun(["select 2"], 2), {
      type: "databaseMessage",
      runId: 2,
      severity: "INFO",
      text: "next",
    });
    await userEvent.click(await screen.findByRole("tab", { name: "Messages" }));
    fake.push(rows(0, [["2", "Ada"]], false, 2), {
      type: "runFinished",
      runId: 2,
      status: "completed",
    });
    expect(screen.getByRole("log")).toHaveTextContent("next");
  });

  it("caps bursts and flushes the pending tail before completion", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["do $$ ... $$"]),
      ...Array.from({ length: MESSAGE_LIMIT + 1001 }, (_, i) => notice(`item ${i}`)),
      { type: "runFinished", runId: 1, status: "completed" },
    );
    const log = screen.getByRole("log");
    expect(log.children).toHaveLength(MESSAGE_LIMIT);
    expect(log.firstElementChild).toHaveTextContent("item 1001");
    expect(log.lastElementChild).toHaveTextContent(`item ${MESSAGE_LIMIT + 1000}`);
    expect(screen.getByText("1001 older messages omitted")).toBeInTheDocument();
  });

  it("preserves the paused position when a tall notice expires and the browser clamps scrollTop", async ({
    onTestFinished,
  }) => {
    const { fake } = await setup();
    const offsets = vi
      .spyOn(HTMLElement.prototype, "offsetTop", "get")
      .mockImplementation(function (this: HTMLElement) {
        const siblings = this.parentElement?.children;
        const index = Array.from(siblings ?? []).indexOf(this);
        // Row 0 is 600px tall, all others are 20px.
        return index * 20 + (index > 0 && siblings?.[0]?.textContent === "NOTICE row 0" ? 580 : 0);
      });
    onTestFinished(() => offsets.mockRestore());
    fake.push(
      startRun(["do $$ ... $$"]),
      ...Array.from({ length: MESSAGE_LIMIT }, (_, i) => notice(`row ${i}`)),
    );
    const log = await screen.findByRole("log");
    await screen.findByText(`row ${MESSAGE_LIMIT - 1}`);
    let top = 0;
    Object.defineProperties(log, {
      scrollHeight: {
        get: () =>
          MESSAGE_LIMIT * 20 + (log.firstElementChild?.textContent === "NOTICE row 0" ? 580 : 0),
      },
      clientHeight: { value: 200 },
      scrollTop: {
        get: () => Math.min(top, log.scrollHeight - log.clientHeight),
        set: (value: number) => {
          top = value;
        },
      },
    });
    const paused = log.scrollHeight - log.clientHeight - 100;
    fireEvent.scroll(log, { target: { scrollTop: paused } });
    fake.push(notice("next"));
    await screen.findByText("next");
    expect(log.scrollTop).toBe(paused - 600);
    // Another eviction before the programmatic scroll event is delivered.
    fake.push(notice("again"));
    await screen.findByText("again");
    expect(log.scrollTop).toBe(paused - 620);
  });

  it("follows new output only while at the bottom", async () => {
    const { fake } = await setup();
    fake.push(startRun(["do $$ ... $$"]), notice("one"));
    const log = await screen.findByRole("log");
    Object.defineProperties(log, { scrollHeight: { value: 300 }, clientHeight: { value: 100 } });
    fireEvent.scroll(log, { target: { scrollTop: 200 } });
    fake.push(notice("two"));
    await screen.findByText("two");
    expect(log.scrollTop).toBe(300);
    fireEvent.scroll(log, { target: { scrollTop: 35 } });
    fake.push(notice("three"));
    await screen.findByText("three");
    expect(log.scrollTop).toBe(35);
  });

  it("opens during execution and keeps notices in order when cancelled", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["do $$ ... $$"]),
      { type: "statementStarted", runId: 1, index: 0 },
      notice("Starting batch"),
    );
    expect(
      await screen.findByRole("tab", { name: "Messages", selected: true }),
    ).toBeInTheDocument();
    expect(screen.getByRole("log")).toHaveTextContent("NOTICE Starting batch");
    await userEvent.click(screen.getByRole("button", { name: "Cancel query" }));
    expect(fake.cancels).toEqual(["pg"]);
    fake.push(
      notice("Stopping"),
      {
        type: "statementFinished",
        runId: 1,
        index: 0,
        elapsedMs: 17,
        result: { type: "cancelled" },
      },
      { type: "runFinished", runId: 1, status: "cancelled" },
    );
    expect(screen.getByRole("log")).toHaveTextContent(/Starting batch.*Stopping/);
    expect(screen.getByText(/Cancelled/)).toBeInTheDocument();
  });

  it("leaves results visible, preserves tab choice and discards stale messages", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["select 1"]),
      rows(0, [["1", "Ada"]]),
      { type: "runFinished", runId: 1, status: "completed" },
      notice("late"),
    );
    expect(screen.getByRole("table")).toBeInTheDocument();
    await userEvent.click(await screen.findByRole("tab", { name: "Messages" }));
    expect(screen.getByRole("log")).toHaveTextContent("late");
    await userEvent.click(screen.getByRole("tab", { selected: false }));
    fake.push(notice("another"));
    expect(screen.getByRole("table")).toBeInTheDocument();
    fake.push(startRun(["select 2"], 2), notice("stale"));
    expect(screen.queryByRole("tablist")).not.toBeInTheDocument();
  });

  it("retains notices when the panel jumps to a failure", async () => {
    const { fake } = await setup();
    fake.push(
      startRun(["do $$ ... $$"]),
      notice("Starting"),
      {
        type: "statementFinished",
        runId: 1,
        index: 0,
        elapsedMs: 2,
        result: { type: "error", message: "boom" },
      },
      { type: "runFinished", runId: 1, status: "failed" },
    );
    expect(screen.getByRole("alert")).toHaveTextContent("boom");
    await userEvent.click(await screen.findByRole("tab", { name: "Messages" }));
    expect(screen.getByRole("log")).toHaveTextContent("Starting");
  });
});

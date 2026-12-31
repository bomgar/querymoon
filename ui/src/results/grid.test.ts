import { describe, expect, it } from "vitest";
import { NUMBER_COLUMN, TEXT_COLUMN } from "../test/resultsSource";
import {
  cellKind,
  columnWidths,
  detailText,
  display,
  keyAction,
  MAX_RESIZE_WIDTH,
  MIN_RESIZE_WIDTH,
  moveColumn,
  resizedWidth,
  rowNumberWidth,
  SORT_INDICATOR_WIDTH,
  scrollToSpan,
  shouldFetchMore,
} from "./grid";

describe("grid helpers", () => {
  it("fetches more near the loaded end", () => {
    expect(shouldFetchMore(460, 500)).toBe(true);
    expect(shouldFetchMore(100, 500)).toBe(false);
  });

  it("sizes columns from header and content within limits", () => {
    const widths = columnWidths(
      [NUMBER_COLUMN, TEXT_COLUMN, { ...TEXT_COLUMN, name: "long" }],
      [["1", "Ada Lovelace", "x".repeat(500)]],
    );
    expect(widths[0]).toBe(35 + 16);
    expect(widths[1]).toBe(Math.round(12 * 8.1 + 16));
    expect(widths[2]).toBe(373 + 16);
    expect(columnWidths([{ ...TEXT_COLUMN, name: "c" }], [[null]])[0]).toBe(35 + 16);
    // A long header with short values still leaves room for the sort indicator.
    const header = columnWidths([{ ...TEXT_COLUMN, name: "customer_id" }], [["7"]])[0] ?? 0;
    expect(header).toBe(Math.round(11 * 9.2 + SORT_INDICATOR_WIDTH + 16));
    expect(rowNumberWidth(0)).toBe(rowNumberWidth(9));
    expect(rowNumberWidth(200_000)).toBe(Math.round(6 * 9.75 + 24));
    expect(rowNumberWidth(1000)).toBeGreaterThan(rowNumberWidth(9));
  });

  it("scales column widths with the font size", () => {
    const columns = [NUMBER_COLUMN, TEXT_COLUMN, { ...TEXT_COLUMN, name: "customer_id" }];
    const cells = [["1", "x".repeat(500), "7"]];
    expect(columnWidths(columns, cells, 2)).toEqual([
      2 * 35 + 16,
      2 * 373 + 16,
      Math.round(11 * 18.4 + SORT_INDICATOR_WIDTH + 16),
    ]);
    // Headers follow the UI's size, cells the editor's.
    expect(columnWidths([columns[2] ?? TEXT_COLUMN], [["7"]], 1, 2)).toEqual([
      Math.round(11 * 9.2 + SORT_INDICATOR_WIDTH + 16),
    ]);
    expect(columnWidths([NUMBER_COLUMN], [["x".repeat(20)]], 1, 2)).toEqual([20 * 16.2 + 16]);
    expect(rowNumberWidth(200_000, 2)).toBe(6 * 19.5 + 24);
  });

  it("displays cells on one line and classifies them", () => {
    expect(display(null)).toBe("NULL");
    expect(display("a\nb\r\nc")).toBe("a↵b↵c");
    expect(display("plain")).toBe("plain");
    expect(cellKind(null, NUMBER_COLUMN)).toBe("null");
    expect(cellKind("1", NUMBER_COLUMN)).toBe("number");
    expect(cellKind("x", undefined)).toBe("text");
  });

  it("clamps resized widths", () => {
    expect(resizedWidth(100, 50)).toBe(150);
    expect(resizedWidth(100, -500)).toBe(MIN_RESIZE_WIDTH);
    expect(resizedWidth(100, 1e6)).toBe(MAX_RESIZE_WIDTH);
  });

  it("formats values for the detail view", () => {
    const json = { ...TEXT_COLUMN, kind: "json" as const };
    expect(detailText('{"a":[1,2]}', json)).toBe('{\n  "a": [\n    1,\n    2\n  ]\n}');
    expect(detailText('{"cut', json)).toBe('{"cut');
    expect(detailText(null, json)).toBe("NULL");
    expect(detailText('{"a":1}', TEXT_COLUMN)).toBe('{"a":1}');
  });

  it("moves the cursor with vim keys and arrows", () => {
    const key = (k: string, ctrlKey = false) => ({ key: k, ctrlKey });
    const at = { row: 5, col: 1 };
    const act = (k: string, cursor: typeof at | null = at, pending = false, ctrl = false) =>
      keyAction(key(k, ctrl), cursor, 100, 4, 20, pending);
    expect(act("j")).toEqual({ type: "move", cursor: { row: 6, col: 1 } });
    expect(act("ArrowUp")).toEqual({ type: "move", cursor: { row: 4, col: 1 } });
    expect(act("h")).toEqual({ type: "move", cursor: { row: 5, col: 0 } });
    expect(act("l")).toEqual({ type: "move", cursor: { row: 5, col: 2 } });
    expect(act("0")).toEqual({ type: "move", cursor: { row: 5, col: 0 } });
    expect(act("$")).toEqual({ type: "move", cursor: { row: 5, col: 3 } });
    expect(act("G")).toEqual({ type: "move", cursor: { row: 99, col: 1 } });
    expect(act("Home")).toEqual({ type: "move", cursor: { row: 0, col: 1 } });
    expect(act("g")).toEqual({ type: "pending" });
    expect(act("g", at, true)).toEqual({ type: "move", cursor: { row: 0, col: 1 } });
    expect(act("d", at, false, true)).toEqual({ type: "move", cursor: { row: 15, col: 1 } });
    expect(act("u", at, false, true)).toEqual({ type: "move", cursor: { row: 0, col: 1 } });
    expect(act("x", at, false, true)).toEqual({ type: "none" });
    expect(act("Enter")).toEqual({ type: "open", row: 5 });
    expect(act("o")).toEqual({ type: "open", row: 5 });
    expect(act("o", null)).toEqual({ type: "none" });
    expect(act("q")).toEqual({ type: "none" });
    // Without a cursor, moving starts at the top left.
    expect(act("j", null)).toEqual({ type: "move", cursor: { row: 0, col: 0 } });
    expect(act("l", null)).toEqual({ type: "move", cursor: { row: 0, col: 1 } });
    // Clamped at the edges; nothing to do in an empty grid.
    expect(keyAction(key("k"), { row: 0, col: 0 }, 3, 2, 10, false)).toEqual({
      type: "move",
      cursor: { row: 0, col: 0 },
    });
    expect(keyAction(key("j"), null, 0, 2, 10, false)).toEqual({ type: "none" });
  });

  it("moves columns and scrolls spans into view", () => {
    expect(moveColumn([0, 1, 2, 3], 0, 2)).toEqual([1, 2, 0, 3]);
    expect(moveColumn([0, 1, 2, 3], 3, 0)).toEqual([3, 0, 1, 2]);
    const same = [0, 1];
    expect(moveColumn(same, 1, 1)).toBe(same);
    expect(moveColumn(same, 0, 5)).toBe(same);
    expect(scrollToSpan(500, 100, 0, 300)).toBe(300);
    expect(scrollToSpan(50, 100, 200, 300)).toBe(50);
    expect(scrollToSpan(250, 100, 200, 300)).toBe(200);
  });
});

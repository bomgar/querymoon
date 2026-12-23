import { describe, expect, it } from "vitest";
import { NUMBER_COLUMN, TEXT_COLUMN } from "../test/resultsSource";
import {
  copyPayload,
  describeSelection,
  isColumnSelected,
  isRowSelected,
  NO_SELECTION,
  rangeAnchor,
  type Selection,
  selectColumn,
  selectRange,
  selectRow,
} from "./selection";

const none = { shift: false, toggle: false };
const shift = { shift: true, toggle: false };
const toggle = { shift: false, toggle: true };

describe("selection", () => {
  it("selects, extends and toggles rows", () => {
    let s: Selection = selectRow(NO_SELECTION, 3, none);
    expect(s).toEqual({ type: "rows", rows: [3], anchor: 3 });
    s = selectRow(s, 1, shift);
    expect(s).toEqual({ type: "rows", rows: [1, 2, 3], anchor: 3 });
    s = selectRow(s, 7, toggle);
    expect(s).toEqual({ type: "rows", rows: [1, 2, 3, 7], anchor: 7 });
    s = selectRow({ type: "rows", rows: [2], anchor: 2 }, 2, toggle);
    expect(s).toEqual(NO_SELECTION);
    // A cell selection does not extend: a new row selection starts.
    expect(selectRow({ type: "cell", row: 0, column: 0 }, 4, shift)).toEqual({
      type: "rows",
      rows: [4],
      anchor: 4,
    });
    expect(isRowSelected({ type: "rows", rows: [1], anchor: 1 }, 1)).toBe(true);
    expect(isRowSelected({ type: "cell", row: 1, column: 0 }, 1)).toBe(false);
  });

  it("selects columns in display order", () => {
    const order = [2, 0, 1];
    let s: Selection = selectColumn(NO_SELECTION, 2, toggle, order);
    expect(s).toEqual({ type: "columns", columns: [2], anchor: 2 });
    s = selectColumn(s, 1, shift, order);
    expect(s).toEqual({ type: "columns", columns: [2, 0, 1], anchor: 2 });
    s = selectColumn(s, 0, toggle, order);
    expect(s).toEqual({ type: "columns", columns: [2, 1], anchor: 0 });
    expect(selectColumn({ type: "columns", columns: [1], anchor: 1 }, 1, toggle, order)).toEqual(
      NO_SELECTION,
    );
    expect(isColumnSelected(s, 1)).toBe(true);
    expect(isColumnSelected(NO_SELECTION, 1)).toBe(false);
  });

  it("slices the displayed columns and collapses back to a plain cell at the anchor", () => {
    const order = [2, 0, 1];
    const anchor = { row: 1, col: 1 };
    const selection = selectRange(anchor, { row: 1, col: 0 }, order);
    expect(rangeAnchor(selection, [1, 2, 0])).toEqual({ row: 1, col: 2 });
    expect(describeSelection(selection)).toBe("1 row × 2 columns selected");
    expect(
      copyPayload(
        selection,
        [NUMBER_COLUMN, TEXT_COLUMN, TEXT_COLUMN],
        [
          ["1", "skip", "a"],
          ["2", "skip", "b"],
        ],
        order,
      ),
    ).toEqual({
      type: "rows",
      columns: [TEXT_COLUMN, NUMBER_COLUMN],
      rows: [["b", "2"]],
    });
    expect(selectRange(anchor, anchor, order)).toEqual({ type: "cell", row: 1, column: 0 });
  });

  it("builds clipboard payloads", () => {
    const columns = [NUMBER_COLUMN, TEXT_COLUMN];
    const rows = [
      ["1", "a"],
      ["2", null],
      ["3", "c"],
    ];
    const order = [1, 0];
    expect(copyPayload(NO_SELECTION, columns, rows, order)).toBeNull();
    expect(copyPayload({ type: "cell", row: 1, column: 1 }, columns, rows, order)).toEqual({
      type: "text",
      text: "NULL",
    });
    expect(copyPayload({ type: "cell", row: 9, column: 1 }, columns, rows, order)).toBeNull();
    expect(copyPayload({ type: "rows", rows: [2, 0, 9], anchor: 2 }, columns, rows, order)).toEqual(
      {
        type: "rows",
        columns: [TEXT_COLUMN, NUMBER_COLUMN],
        rows: [
          ["a", "1"],
          ["c", "3"],
        ],
      },
    );
    expect(copyPayload({ type: "columns", columns: [0], anchor: 0 }, columns, rows, order)).toEqual(
      { type: "rows", columns: [NUMBER_COLUMN], rows: [["1"], ["2"], ["3"]] },
    );
  });

  it("describes the selection", () => {
    expect(describeSelection(NO_SELECTION)).toBeNull();
    expect(describeSelection({ type: "cell", row: 0, column: 0 })).toBe("1 cell selected");
    expect(describeSelection({ type: "rows", rows: [1], anchor: 1 })).toBe("1 row selected");
    expect(describeSelection({ type: "rows", rows: [1, 2], anchor: 1 })).toBe("2 rows selected");
    expect(describeSelection({ type: "columns", columns: [0, 1], anchor: 0 })).toBe(
      "2 columns selected",
    );
  });
});

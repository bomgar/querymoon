import type { Cell, ResultColumn } from "../backend";
import type { Cursor } from "./grid";

type CellSelection = { type: "cell"; row: number; column: number };

/** What is selected in the grid: one cell, a rectangle, rows, or columns (indices in `columns`). */
export type Selection =
  | { type: "none" }
  | CellSelection
  | { type: "range"; anchor: CellSelection; first: number; last: number; columns: number[] }
  | { type: "rows"; rows: number[]; anchor: number }
  | { type: "columns"; columns: number[]; anchor: number };

export const NO_SELECTION: Selection = { type: "none" };

export type Modifiers = { shift: boolean; toggle: boolean };

function range(from: number, to: number): number[] {
  const [a, b] = from <= to ? [from, to] : [to, from];
  return Array.from({ length: b - a + 1 }, (_, i) => a + i);
}

/** Resolve the original corner against the current display order for Shift-click. */
export function rangeAnchor(selection: Selection, order: number[]): Cursor | null {
  const cell = selection.type === "range" ? selection.anchor : selection;
  if (cell.type !== "cell") return null;
  const col = order.indexOf(cell.column);
  return col < 0 ? null : { row: cell.row, col };
}

/** Drag endpoints use display positions. Keep the selected column identities across reordering. */
export function selectRange(anchor: Cursor, end: Cursor, order: number[]): Selection {
  const start: CellSelection = {
    type: "cell",
    row: anchor.row,
    column: order[anchor.col] as number,
  };
  if (anchor.row === end.row && anchor.col === end.col) {
    return start;
  }
  return {
    type: "range",
    anchor: start,
    first: Math.min(anchor.row, end.row),
    last: Math.max(anchor.row, end.row),
    columns: order.slice(Math.min(anchor.col, end.col), Math.max(anchor.col, end.col) + 1),
  };
}

function toggled(list: number[], item: number): number[] {
  return list.includes(item) ? list.filter((i) => i !== item) : [...list, item];
}

/** Selecting a row (row number click / keyboard): shift extends, ctrl toggles. */
export function selectRow(current: Selection, row: number, mods: Modifiers): Selection {
  if (current.type === "rows" && mods.shift) {
    return { type: "rows", rows: range(current.anchor, row), anchor: current.anchor };
  }
  if (current.type === "rows" && mods.toggle) {
    const rows = toggled(current.rows, row);
    return rows.length ? { type: "rows", rows, anchor: row } : NO_SELECTION;
  }
  return { type: "rows", rows: [row], anchor: row };
}

/**
 * Selecting a column (ctrl-click on its header): ctrl toggles, shift extends over
 * the display order (`order` = column indices left to right).
 */
export function selectColumn(
  current: Selection,
  column: number,
  mods: Modifiers,
  order: number[],
): Selection {
  if (current.type === "columns" && mods.shift) {
    const from = order.indexOf(current.anchor);
    const to = order.indexOf(column);
    const columns = range(from, to).map((p) => order[p] as number);
    return { type: "columns", columns, anchor: current.anchor };
  }
  if (current.type === "columns") {
    const columns = toggled(current.columns, column);
    return columns.length ? { type: "columns", columns, anchor: column } : NO_SELECTION;
  }
  return { type: "columns", columns: [column], anchor: column };
}

export function isRowSelected(selection: Selection, row: number): boolean {
  return selection.type === "rows" && selection.rows.includes(row);
}

export function isColumnSelected(selection: Selection, column: number): boolean {
  return selection.type === "columns" && selection.columns.includes(column);
}

/** What copying puts on the clipboard. */
export type CopyPayload =
  { type: "text"; text: string } | { type: "rows"; columns: ResultColumn[]; rows: Cell[][] };

/**
 * The selection as clipboard content: a single cell is its plain value (NULL as
 * `NULL`); rows and columns follow the displayed column order, rows top to bottom.
 */
export function copyPayload(
  selection: Selection,
  columns: ResultColumn[],
  rows: Cell[][],
  order: number[],
): CopyPayload | null {
  switch (selection.type) {
    case "none":
      return null;
    case "cell": {
      const cell = rows[selection.row]?.[selection.column];
      return cell === undefined ? null : { type: "text", text: cell ?? "NULL" };
    }
    case "rows": {
      const picked = [...selection.rows].sort((a, b) => a - b).filter((r) => r < rows.length);
      return {
        type: "rows",
        columns: order.map((i) => columns[i] as ResultColumn),
        rows: picked.map((r) => order.map((i) => (rows[r] as Cell[])[i] ?? null)),
      };
    }
    case "range":
    case "columns": {
      const picked =
        selection.type === "range" ? rows.slice(selection.first, selection.last + 1) : rows;
      const shown = order.filter((i) => selection.columns.includes(i));
      return {
        type: "rows",
        columns: shown.map((i) => columns[i] as ResultColumn),
        rows: picked.map((row) => shown.map((i) => row[i] ?? null)),
      };
    }
  }
}

/** A short description of the selection for the status line. */
export function describeSelection(selection: Selection): string | null {
  switch (selection.type) {
    case "none":
      return null;
    case "cell":
      return "1 cell selected";
    case "rows":
      return `${selection.rows.length} row${selection.rows.length === 1 ? "" : "s"} selected`;
    case "range": {
      const height = selection.last - selection.first + 1;
      const width = selection.columns.length;
      return `${height} row${height === 1 ? "" : "s"} × ${width} column${width === 1 ? "" : "s"} selected`;
    }
    case "columns":
      return `${selection.columns.length} column${selection.columns.length === 1 ? "" : "s"} selected`;
  }
}

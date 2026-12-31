import type { Cell, ResultColumn } from "../backend";
import { keys, panelKey } from "../panelKeys";

/** Fetch more rows when the view gets this close to the loaded end. */
export const PREFETCH_ROWS = 50;

/** Whether the rows up to `end` come close enough to `total` to fetch more. */
export function shouldFetchMore(end: number, total: number, prefetch = PREFETCH_ROWS): boolean {
  return total - end <= prefetch;
}

/** Text widths at the stylesheet size. The scales below adapt them (see uiSizes.ts). */
const CHAR_WIDTH = 8.1;
const PADDING = 16;
/** Limits of the text's width; the padding comes on top and does not scale. */
const MIN_CONTENT = 35;
const MAX_CONTENT = 373;
/** Rows sampled to size columns. */
const SAMPLE = 200;

/** Header names are bold UI text, a little wider per character than the cells. */
const HEADER_CHAR_WIDTH = 9.2;
/** Room for the sort indicator and gap next to a header name. */
export const SORT_INDICATOR_WIDTH = 16;

/** Column widths in pixels, from the header and a sample of the rows. Headers are
 * UI text (`scale`), cells have the editor's font (`monoScale`). */
export function columnWidths(
  columns: ResultColumn[],
  rows: Cell[][],
  scale = 1,
  monoScale = scale,
): number[] {
  return columns.map((column, i) => {
    const header = column.name.length * HEADER_CHAR_WIDTH * scale + SORT_INDICATOR_WIDTH;
    let longest = 0;
    for (const row of rows.slice(0, SAMPLE)) {
      longest = Math.max(longest, display(row[i] ?? null).length);
    }
    const content = Math.max(header, longest * CHAR_WIDTH * monoScale);
    return Math.round(
      Math.min(MAX_CONTENT * monoScale, Math.max(MIN_CONTENT * monoScale, content)) + PADDING,
    );
  });
}

/** Width of the row-number column for `total` rows (generous: digits in the UI
 * font can be wider than in the grid's monospace font). */
export function rowNumberWidth(total: number, scale = 1): number {
  return Math.round(Math.max(3, String(Math.max(1, total)).length) * 9.75 * scale + 24);
}

/** A cell's text in the grid: one line (line breaks shown as ↵). */
export function display(cell: Cell): string {
  if (cell === null) {
    return "NULL";
  }
  return cell.includes("\n") ? cell.replaceAll(/\r?\n/g, "↵") : cell;
}

/** Display kind shared by the grid and row details. */
export function cellKind(cell: Cell, column: ResultColumn | undefined): string {
  if (cell === null) {
    return "null";
  }
  return column?.kind ?? "text";
}

export const MIN_RESIZE_WIDTH = 32;
export const MAX_RESIZE_WIDTH = 2000;

/** A column's width after dragging its edge by `delta` pixels. */
export function resizedWidth(start: number, delta: number): number {
  return Math.round(Math.min(MAX_RESIZE_WIDTH, Math.max(MIN_RESIZE_WIDTH, start + delta)));
}

/** A value for the row detail view: JSON indented, everything else as it is. */
export function detailText(cell: Cell, column: ResultColumn | undefined): string {
  if (cell === null) {
    return "NULL";
  }
  if (column?.kind === "json") {
    try {
      return JSON.stringify(JSON.parse(cell), null, 2);
    } catch {
      return cell; // Cut or otherwise not parseable: show it unchanged.
    }
  }
  return cell;
}

/** A cell of the grid: row index and display column position. */
export type Cursor = { row: number; col: number };

/** What a key does to the cell cursor. */
export type KeyAction =
  | { type: "move"; cursor: Cursor }
  | { type: "open"; row: number }
  /** First `g` of `gg`. */
  | { type: "pending" }
  | { type: "none" };

/**
 * Vim-like keys (and arrows) on the cell cursor: `h` `j` `k` `l`, `0` `$`, `gg` `G`,
 * `Ctrl-d` `Ctrl-u` (half a page), `Home` `End`, `Enter`/`o` to open the row.
 */
export function keyAction(
  event: { key: string; ctrlKey: boolean },
  cursor: Cursor | null,
  rowCount: number,
  colCount: number,
  pageRows: number,
  pendingG: boolean,
): KeyAction {
  if (rowCount === 0 || colCount === 0) {
    return { type: "none" };
  }
  const at = cursor ?? { row: -1, col: 0 };
  const row = (r: number) => Math.max(0, Math.min(rowCount - 1, r));
  const col = (c: number) => Math.max(0, Math.min(colCount - 1, c));
  const move = (r: number, c: number): KeyAction => ({
    type: "move",
    cursor: { row: row(r), col: col(c) },
  });
  const half = Math.max(1, Math.floor(pageRows / 2));
  switch (panelKey(event)) {
    case keys.down:
      return move(at.row + half, at.col);
    case keys.up:
      return move(at.row - half, at.col);
    case "ArrowDown":
      return move(at.row + 1, at.col);
    case "ArrowUp":
      return move(at.row - 1, at.col);
    case "ArrowLeft":
      return move(Math.max(at.row, 0), at.col - 1);
    case "ArrowRight":
      return move(Math.max(at.row, 0), at.col + 1);
    case "0":
      return move(Math.max(at.row, 0), 0);
    case "$":
      return move(Math.max(at.row, 0), colCount - 1);
    case "End":
      return move(rowCount - 1, at.col);
    case "Home":
      return move(0, at.col);
    case "g":
      return pendingG ? move(0, at.col) : { type: "pending" };
    case "Enter":
      return cursor ? { type: "open", row: cursor.row } : { type: "none" };
    default:
      return { type: "none" };
  }
}

/** `order` with the column at display position `from` moved to position `to`. */
export function moveColumn(order: number[], from: number, to: number): number[] {
  if (from === to || from < 0 || to < 0 || from >= order.length || to >= order.length) {
    return order;
  }
  const next = order.slice();
  const [moved] = next.splice(from, 1);
  next.splice(to, 0, moved as number);
  return next;
}

/** The horizontal scroll position that shows the span `[left, left + width)`. */
export function scrollToSpan(
  left: number,
  width: number,
  scrollLeft: number,
  viewport: number,
): number {
  if (left < scrollLeft) {
    return left;
  }
  if (left + width > scrollLeft + viewport) {
    return Math.max(0, left + width - viewport);
  }
  return scrollLeft;
}

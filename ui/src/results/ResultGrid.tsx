import { IconArrowDown, IconArrowUp } from "@tabler/icons-react";
import { useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Cell, ResultColumn } from "../backend";
import { keys, panelKey } from "../panelKeys";
import { isInView, keepPosition, scrollToSpan, startOf } from "../scrollSpan";
import { ContextMenu, type MenuGroup, type MenuItem } from "../tree/ContextMenu";
import { UiSizesContext } from "../uiSizes";
import { useVirtualRows } from "../useVirtualRows";
import {
  type Cursor,
  cellKind,
  columnWidths,
  display,
  keyAction,
  moveColumn,
  resizedWidth,
  rowNumberWidth,
  shouldFetchMore,
} from "./grid";
import { editedRows, type SortOrder } from "./model";
import styles from "./ResultGrid.module.css";
import {
  type CopyPayload,
  copyPayload,
  isColumnSelected,
  isRowSelected,
  NO_SELECTION,
  rangeAnchor,
  type Selection,
  selectColumn,
  selectRange,
  selectRow,
} from "./selection";

export type ResultGridProps = {
  onHelp?: () => void;
  columns: ResultColumn[];
  rows: Cell[][];
  /** More rows can be loaded; `onLoadMore` is called when the view nears the end. */
  more: boolean;
  loadingMore: boolean;
  onLoadMore: () => void;
  /** The selected row, if any. */
  selected?: number | null;
  onSelect?: (index: number) => void;
  /** Double-click, Enter or `o` on a row. */
  onOpen?: (index: number) => void;
  /** The current sort (column = index in `columns`). */
  sort?: SortOrder | null;
  /** A header was clicked (column = index in `columns`). */
  onSort?: (column: number) => void;
  /** Rows, columns, a range or a cell selected for copying. */
  selection?: Selection;
  onSelection?: (selection: Selection) => void;
  /** `y` or Ctrl+C in the grid. */
  onCopy?: (payload: CopyPayload) => void;
  /** Display order (column indices left to right), if the parent keeps it. */
  order?: number[];
  onOrder?: (order: number[]) => void;
  /** Cell editing; without it the grid is read-only. */
  editing?: GridEditing;
};

/** How the grid edits cells (column = index in `columns`). */
export type GridEditing = {
  /** The result can be edited at all (else keys only say why not). */
  editable: boolean;
  /** New values by row, then column (shown instead of the loaded ones). */
  changes: Record<number, Record<number, Cell>>;
  /** Why a cell cannot be edited now (`null`: it can). */
  blocker: (row: number, column: number) => string | null;
  /** A cell gets a new value. */
  onEdit: (row: number, column: number, value: Cell) => void;
  /** A cell's change is undone. */
  onRevert: (row: number, column: number) => void;
  /** Editing a cell was refused, for this reason. */
  onRefused: (reason: string) => void;
  /** The row that failed when saving. */
  failedRow: number | null;
};

/**
 * The cell being edited: row, display position and the text so far; `fromNull`
 * when it was NULL (an empty text then keeps it NULL, `x` is for setting it).
 */
type InlineEdit = {
  row: number;
  col: number;
  text: string;
  fromNull: boolean;
  /** Started with the mouse: the text is selected, so typing replaces it. */
  replace: boolean;
};

/** Key of the row-number column in the resized widths. */
const NUMBER_COLUMN = -1;

/**
 * A virtualized table: rows near the viewport and an active editor stay mounted. Column widths fit
 * the content and can be dragged, columns can be reordered by dragging their
 * header; give the grid a new `key` for a new result.
 */
export function ResultGrid({
  onHelp,
  columns,
  rows,
  more,
  loadingMore,
  onLoadMore,
  selected = null,
  onSelect,
  onOpen,
  sort = null,
  onSort,
  selection = NO_SELECTION,
  onSelection,
  onCopy,
  order: orderProp,
  onOrder,
  editing,
}: ResultGridProps) {
  const { scale, monoScale, gridRowHeight: rowHeight } = useContext(UiSizesContext);
  const scroller = useRef<HTMLDivElement>(null);
  const [viewportWidth, setViewportWidth] = useState(0);
  // Widths the user dragged, by column index (in `columns`).
  const [resized, setResized] = useState<Record<number, number>>({});
  // Display order: position → index in `columns`.
  const [ownOrder, setOwnOrder] = useState<number[]>(() => columns.map((_, i) => i));
  const order = orderProp ?? ownOrder;
  const setOrder = (next: number[]) => {
    setOwnOrder(next);
    onOrder?.(next);
  };
  // Cursor column (display position); the row is `selected`.
  const [cursorCol, setCursorCol] = useState(0);
  const pendingG = useRef(false);
  const [inline, setInline] = useState<InlineEdit | null>(null);
  // Set once the inline editor ends: moving focus back to the grid blurs it,
  // and that blur must not keep text that Escape threw away.
  const inlineEnded = useRef(false);
  const [menu, setMenu] = useState<{ x: number; y: number; row: number; col: number } | null>(null);
  /** A cell's value as shown: its new value if edited, else the loaded one. */
  const valueAt = (row: number, column: number): Cell => {
    const changed = editing?.changes[row]?.[column];
    return changed !== undefined ? changed : (rows[row]?.[column] ?? null);
  };
  const dragFrom = useRef<number | null>(null);
  const anchor = useRef<Cursor | null>(null);
  // Release can happen outside the grid or after the starting row has scrolled away.
  useEffect(() => {
    const stop = () => {
      anchor.current = null;
    };
    window.addEventListener("mouseup", stop, true);
    window.addEventListener("blur", stop);
    return () => {
      window.removeEventListener("mouseup", stop, true);
      window.removeEventListener("blur", stop);
    };
  }, []);
  const fitted = useMemo(
    () => columnWidths(columns, rows, scale, monoScale),
    [columns, rows, scale, monoScale],
  );
  const widths = fitted.map((w, i) => resized[i] ?? w);
  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    const measure = () => setViewportWidth(element.clientWidth);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  // The row-number column grows with the row count unless the user resized it.
  // Cap the displayed width so the pinned column cannot cover all the data.
  const numberWidth = Math.min(
    resized[NUMBER_COLUMN] ?? rowNumberWidth(rows.length, monoScale),
    viewportWidth > 0 ? Math.floor(viewportWidth / 2) : Infinity,
  );
  const shown = order.filter((i) => i < columns.length);
  const startCorner = (cell: Cursor, shift: boolean) =>
    shift ? (rangeAnchor(selection, shown) ?? cell) : cell;
  const extendRange = (end: Cursor) => {
    if (!anchor.current) return;
    setCursorCol(end.col);
    onSelect?.(end.row);
    onSelection?.(selectRange(anchor.current, end, shown));
  };
  const totalWidth = numberWidth + shown.reduce((sum, i) => sum + (widths[i] ?? 0), 0);
  const template = `${numberWidth}px ${shown.map((i) => `${widths[i]}px`).join(" ")}`;

  const virtual = useVirtualRows(
    scroller,
    rows.length,
    rowHeight,
    inline?.row,
    rowHeight,
    selected ?? undefined,
  );
  // The same for the columns: a new text size changes the fitted widths, so keep
  // the same columns in view, and the cursor's if it was.
  const scrolledLeft = useRef(0);
  const laidOut = useRef<{ scale: number; monoScale: number; widths: number[]; number: number }>(
    undefined,
  );
  useLayoutEffect(() => {
    const before = laidOut.current;
    const shownWidths = shown.map((i) => widths[i] ?? 0);
    laidOut.current = { scale, monoScale, widths: shownWidths, number: numberWidth };
    const element = scroller.current;
    if (!element || !before || (before.scale === scale && before.monoScale === monoScale)) {
      return;
    }
    const old = scrolledLeft.current;
    let left = keepPosition(before.widths, shownWidths, old);
    const start = startOf(before.widths, cursorCol);
    const width = before.widths[cursorCol] ?? 0;
    if (selected !== null && isInView(start, width, old, element.clientWidth - before.number)) {
      left = scrollToSpan(
        startOf(shownWidths, cursorCol),
        shownWidths[cursorCol] ?? 0,
        left,
        element.clientWidth - numberWidth,
      );
    }
    element.scrollLeft = left;
    scrolledLeft.current = element.scrollLeft;
  });
  const items = virtual.getVirtualItems();
  // Prefetch from the viewport, ignoring any off-screen editor.
  const end = virtual.range ? virtual.range.endIndex + 1 + virtual.options.overscan : 0;

  // A new sort brings a new first page: back to the top.
  const sortKey = sort ? `${sort.column}:${sort.descending}` : "";
  useEffect(() => {
    void sortKey; // Runs when the sort changes.
    virtual.scrollToOffset(0);
  }, [sortKey, virtual]);

  useEffect(() => {
    if (more && !loadingMore && shouldFetchMore(end, rows.length)) {
      onLoadMore();
    }
  }, [more, loadingMore, end, rows.length, onLoadMore]);

  /** Scrolls so that the cell is visible. */
  const reveal = (cursor: Cursor) => {
    const element = scroller.current;
    if (!element) {
      return;
    }
    virtual.scrollToIndex(cursor.row);
    const left = shown.slice(0, cursor.col).reduce((sum, i) => sum + (widths[i] ?? 0), 0);
    const width = widths[shown[cursor.col] ?? 0] ?? 0;
    // The row numbers stay in view on the left; scroll the rest.
    element.scrollLeft = scrollToSpan(
      left,
      width,
      element.scrollLeft,
      Math.max(0, element.clientWidth - numberWidth),
    );
  };

  /** Starts editing a cell (display position `col`), or says why it cannot be. */
  const startEdit = (row: number, col: number, replace = false) => {
    if (!editing) {
      return;
    }
    const column = shown[col] ?? 0;
    const reason = editing.blocker(row, column);
    if (reason !== null) {
      editing.onRefused(reason);
      return;
    }
    if (!replace) {
      reveal({ row, col });
    }
    setCursorCol(col);
    onSelect?.(row);
    inlineEnded.current = false;
    const value = valueAt(row, column);
    setInline({ row, col, text: value ?? "", fromNull: value === null, replace });
  };

  /** Ends inline editing, keeping the text unless cancelled; `move` steps the cursor. */
  const finishEdit = (keep: boolean, move = 0) => {
    if (!inline || inlineEnded.current) {
      return;
    }
    inlineEnded.current = true;
    const column = shown[inline.col] ?? 0;
    // Opening a NULL cell and leaving it empty is no change to ''.
    if (keep && !(inline.fromNull && inline.text === "")) {
      editing?.onEdit(inline.row, column, inline.text);
    }
    setInline(null);
    const col = Math.max(0, Math.min(shown.length - 1, inline.col + move));
    setCursorCol(col);
    onSelection?.({ type: "cell", row: inline.row, column: shown[col] ?? 0 });
    scroller.current?.focus();
  };

  /** Sets a cell to NULL (display position `col`), or says why it cannot be. */
  const setNull = (row: number, col: number) => {
    const column = shown[col] ?? 0;
    const reason = editing?.blocker(row, column) ?? null;
    if (reason !== null) {
      editing?.onRefused(reason);
    } else {
      editing?.onEdit(row, column, null);
    }
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.target !== e.currentTarget) {
      return; // Keys of the inline editor or a menu.
    }
    const key = panelKey(e);
    const pending = pendingG.current;
    pendingG.current = false;
    if (key === keys.help) {
      e.preventDefault();
      onHelp?.();
      return;
    }
    if (
      key === "ContextMenu" &&
      editing?.editable &&
      selected !== null &&
      rows[selected] &&
      shown[cursorCol] !== undefined
    ) {
      e.preventDefault();
      reveal({ row: selected, col: cursorCol });
      const grid = e.currentTarget;
      const cell = grid.querySelector("[data-cursor]");
      const rect = cell?.getBoundingClientRect();
      // A scrolled-away cursor may still be waiting for its virtual row to mount.
      const bounds = grid.getBoundingClientRect();
      const header = grid.querySelectorAll("thead th")[cursorCol + 1];
      setMenu({
        row: selected,
        col: cursorCol,
        x: rect?.left ?? header?.getBoundingClientRect().left ?? bounds.left,
        y: rect?.bottom ?? bounds.top + (selected + 2) * rowHeight - grid.scrollTop,
      });
      return;
    }
    if (editing && selected !== null && !e.ctrlKey && !e.metaKey && !e.altKey) {
      const column = shown[cursorCol] ?? 0;
      switch (e.key) {
        case "i":
          e.preventDefault();
          startEdit(selected, cursorCol);
          return;
        case "x":
          e.preventDefault();
          setNull(selected, cursorCol);
          return;
        case "u":
          e.preventDefault();
          editing.onRevert(selected, column);
          return;
      }
    }
    if (key === keys.copy || (!e.altKey && (e.ctrlKey || e.metaKey) && e.key === "c")) {
      const payload = copyPayload(
        selection,
        columns,
        editedRows(rows, editing?.changes ?? {}),
        shown,
      );
      if (payload) {
        e.preventDefault();
        onCopy?.(payload);
      }
      return;
    }
    // Shift+J/K or Shift+arrows extend a row selection from the cursor.
    if (
      rows.length > 0 &&
      !e.altKey &&
      !e.ctrlKey &&
      !e.metaKey &&
      (e.key === "J" ||
        e.key === "K" ||
        (e.shiftKey && (e.key === "ArrowDown" || e.key === "ArrowUp")))
    ) {
      e.preventDefault();
      const from = selected ?? 0;
      const down = e.key === "J" || e.key === "ArrowDown";
      const to = Math.max(0, Math.min(rows.length - 1, from + (down ? 1 : -1)));
      const base: Selection =
        selection.type === "rows" ? selection : { type: "rows", rows: [from], anchor: from };
      onSelection?.(selectRow(base, to, { shift: true, toggle: false }));
      onSelect?.(to);
      reveal({ row: to, col: cursorCol });
      return;
    }
    const cursor = selected === null ? null : { row: selected, col: cursorCol };
    const pageRows = Math.floor(e.currentTarget.clientHeight / rowHeight);
    const action = keyAction(e, cursor, rows.length, shown.length, pageRows, pending);
    pendingG.current = action.type === "pending";
    switch (action.type) {
      case "move":
        e.preventDefault();
        setCursorCol(action.cursor.col);
        onSelect?.(action.cursor.row);
        onSelection?.({
          type: "cell",
          row: action.cursor.row,
          column: shown[action.cursor.col] ?? 0,
        });
        reveal(action.cursor);
        break;
      case "open":
        e.preventDefault();
        onOpen?.(action.row);
        break;
      case "pending":
        e.preventDefault();
        break;
      case "none":
        break;
    }
  };

  const startResize = (index: number, e: React.PointerEvent<HTMLElement>) => {
    e.preventDefault();
    e.stopPropagation();
    const handle = e.currentTarget;
    const startX = e.clientX;
    const startWidth = index === NUMBER_COLUMN ? numberWidth : (widths[index] ?? 0);
    handle.setPointerCapture?.(e.pointerId);
    const move = (event: PointerEvent) => {
      setResized((r) => ({ ...r, [index]: resizedWidth(startWidth, event.clientX - startX) }));
    };
    const up = (event: PointerEvent) => {
      handle.releasePointerCapture?.(event.pointerId);
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", up);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", up);
  };

  /** Back to the fitted width. */
  const fitColumn = (index: number) =>
    setResized((r) => {
      const { [index]: _, ...rest } = r;
      return rest;
    });

  const grip = (index: number, testId: string) => (
    <span
      className={styles.resize}
      aria-hidden="true"
      data-testid={testId}
      onPointerDown={(e) => startResize(index, e)}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => {
        e.stopPropagation();
        fitColumn(index);
      }}
    />
  );

  /** The context menu of a cell (display position `col`): editing, then viewing. */
  const cellMenu = (row: number, col: number): MenuGroup[] => {
    const column = shown[col] ?? 0;
    const edit: MenuItem[] = [
      { label: "Edit cell (i)", onSelect: () => startEdit(row, col, true) },
      { label: "Set NULL (x)", onSelect: () => setNull(row, col) },
    ];
    if (editing?.changes[row]?.[column] !== undefined) {
      edit.push({ label: "Revert cell (u)", onSelect: () => editing.onRevert(row, column) });
    }
    return [edit, onOpen ? [{ label: "Show row (o)", onSelect: () => onOpen(row) }] : []];
  };

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the grid takes vim-like keys to move the cursor.
    <div
      data-pane-target=""
      ref={scroller}
      className={styles.grid}
      // biome-ignore lint/a11y/noNoninteractiveTabindex: focusable so it can take those keys.
      tabIndex={0}
      onKeyDown={onKeyDown}
      onScroll={(e) => {
        scrolledLeft.current = e.currentTarget.scrollLeft;
      }}
      onBlur={() => {
        pendingG.current = false;
      }}
    >
      <table className={styles.table} aria-rowcount={rows.length + 1} style={{ width: totalWidth }}>
        <thead className={styles.header}>
          <tr className={styles.row} style={{ gridTemplateColumns: template }}>
            <th scope="col" className={styles.number} aria-label="Row number">
              {grip(NUMBER_COLUMN, "resize-number")}
            </th>
            {shown.map((index, position) => {
              const column = columns[index] as ResultColumn;
              const sorted = sort?.column === index ? sort : null;
              return (
                <th
                  key={index}
                  scope="col"
                  title={column.dataType || undefined}
                  aria-sort={sorted ? (sorted.descending ? "descending" : "ascending") : undefined}
                  aria-selected={isColumnSelected(selection, index) || undefined}
                  data-sortable={onSort ? true : undefined}
                  draggable
                  onDragStart={(e) => {
                    dragFrom.current = position;
                    e.dataTransfer?.setData("text/plain", column.name);
                  }}
                  onDragOver={(e) => e.preventDefault()}
                  onDrop={(e) => {
                    e.preventDefault();
                    if (dragFrom.current !== null) {
                      setOrder(moveColumn(shown, dragFrom.current, position));
                    }
                    dragFrom.current = null;
                  }}
                  onClick={(e) => {
                    if (e.ctrlKey || e.metaKey || (e.shiftKey && selection.type === "columns")) {
                      onSelection?.(
                        selectColumn(
                          selection,
                          index,
                          { shift: e.shiftKey, toggle: e.ctrlKey || e.metaKey },
                          shown,
                        ),
                      );
                    } else {
                      onSort?.(index);
                    }
                  }}
                >
                  <span className={styles.headerName}>{column.name}</span>
                  {sorted &&
                    (sorted.descending ? (
                      <IconArrowDown className={styles.sort} size={12} aria-hidden="true" />
                    ) : (
                      <IconArrowUp className={styles.sort} size={12} aria-hidden="true" />
                    ))}
                  {grip(index, `resize-${index}`)}
                </th>
              );
            })}
          </tr>
        </thead>
        <tbody className={styles.body} style={{ height: virtual.getTotalSize() }}>
          {items.map(({ index: rowIndex, start }) => {
            const row = rows[rowIndex];
            if (!row) return null;
            const rowSelected = isRowSelected(selection, rowIndex);
            const highlighted = rowSelected || (selection.type === "none" && rowIndex === selected);
            return (
              <tr
                key={rowIndex}
                className={rowIndex % 2 ? `${styles.row} ${styles.alt}` : styles.row}
                data-failed={editing?.failedRow === rowIndex || undefined}
                data-highlighted={highlighted || undefined}
                aria-rowindex={rowIndex + 2}
                aria-selected={rowSelected || rowIndex === selected}
                style={{ top: start - rowHeight, gridTemplateColumns: template }}
                onClick={(e) => {
                  const target = e.target as HTMLElement;
                  const col = target.closest("td")?.dataset.col;
                  if (col !== undefined) {
                    const end = { row: rowIndex, col: Number(col) };
                    setCursorCol(end.col);
                    onSelection?.(selectRange(startCorner(end, e.shiftKey), end, shown));
                  } else if (target.closest("th")) {
                    // The row number selects whole rows (shift extends, ctrl toggles).
                    onSelection?.(
                      selectRow(selection, rowIndex, {
                        shift: e.shiftKey,
                        toggle: e.ctrlKey || e.metaKey,
                      }),
                    );
                  }
                  onSelect?.(rowIndex);
                }}
                onDoubleClick={() => onOpen?.(rowIndex)}
              >
                <th scope="row" className={styles.number}>
                  {rowIndex + 1}
                </th>
                {shown.map((index, position) => {
                  const column = columns[index];
                  const changed = editing?.changes[rowIndex]?.[index];
                  const cell = changed !== undefined ? changed : (row[index] ?? null);
                  const text = display(cell);
                  const cursor = rowIndex === selected && position === cursorCol;
                  const inRange =
                    selection.type === "range" &&
                    rowIndex >= selection.first &&
                    rowIndex <= selection.last &&
                    selection.columns.includes(index);
                  const state = {
                    "data-cursor": cursor || undefined,
                    "data-selected": inRange || isColumnSelected(selection, index) || undefined,
                    "data-edited": changed !== undefined || undefined,
                  };
                  if (inline && inline.row === rowIndex && inline.col === position) {
                    return (
                      <td key={index} data-editing {...state} data-col={position}>
                        <textarea
                          className={styles.cellEditor}
                          aria-label={`New value of ${column?.name ?? "the cell"}`}
                          // biome-ignore lint/a11y/noAutofocus: editing starts in the cell.
                          autoFocus
                          rows={1}
                          spellCheck={false}
                          value={inline.text}
                          onFocus={(e) => {
                            // Mouse: select all, typing replaces; `i`: cursor at the end.
                            const input = e.currentTarget;
                            if (inline.replace) {
                              input.select();
                            } else {
                              input.setSelectionRange(input.value.length, input.value.length);
                            }
                          }}
                          onChange={(e) => setInline({ ...inline, text: e.target.value })}
                          onBlur={() => finishEdit(true)}
                          onKeyDown={(e) => {
                            e.stopPropagation();
                            if (e.key === "Escape") {
                              e.preventDefault();
                              finishEdit(false);
                            } else if (e.key === "Enter" && !e.shiftKey) {
                              e.preventDefault();
                              finishEdit(true);
                            } else if (e.key === "Tab") {
                              e.preventDefault();
                              finishEdit(true, e.shiftKey ? -1 : 1);
                            }
                          }}
                        />
                      </td>
                    );
                  }
                  return (
                    <td
                      key={index}
                      data-kind={cellKind(cell, column)}
                      {...state}
                      title={
                        changed !== undefined
                          ? `Changed (was ${display(row[index] ?? null)})`
                          : cell !== null && text.length > 40
                            ? cell
                            : undefined
                      }
                      data-col={position}
                      onMouseDown={(e) => {
                        if (e.button === 0)
                          anchor.current = startCorner(
                            { row: rowIndex, col: position },
                            e.shiftKey,
                          );
                      }}
                      onMouseEnter={(e) => {
                        if (e.buttons & 1) extendRange({ row: rowIndex, col: position });
                      }}
                      onDoubleClick={(e) => {
                        if (editing && editing.blocker(rowIndex, index) === null) {
                          e.stopPropagation();
                          startEdit(rowIndex, position, true);
                        }
                      }}
                      onContextMenu={(e) => {
                        if (editing?.editable) {
                          e.preventDefault();
                          setCursorCol(position);
                          onSelect?.(rowIndex);
                          setMenu({ x: e.clientX, y: e.clientY, row: rowIndex, col: position });
                        }
                      }}
                    >
                      {text}
                    </td>
                  );
                })}
              </tr>
            );
          })}
        </tbody>
      </table>
      {menu && editing && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          groups={cellMenu(menu.row, menu.col)}
          onClose={() => setMenu(null)}
        />
      )}
    </div>
  );
}

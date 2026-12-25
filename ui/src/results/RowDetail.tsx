import { IconX } from "@tabler/icons-react";
import type { Cell, ResultColumn } from "../backend";
import { cellKind, detailText } from "./grid";
import styles from "./RowDetail.module.css";

export type RowDetailProps = {
  columns: ResultColumn[];
  row: Cell[];
  /** Zero-based row index, shown one-based. */
  index: number;
  onClose: () => void;
};

/** All values of one row, one per column; JSON is indented. */
export function RowDetail({ columns, row, index, onClose }: RowDetailProps) {
  return (
    <aside className={styles.detail} aria-label={`Row ${index + 1}`}>
      <header className={styles.header}>
        <span>Row {index + 1}</span>
        <button
          type="button"
          className="pane-button"
          aria-label="Close row details"
          onClick={onClose}
        >
          <IconX size={12} aria-hidden="true" />
        </button>
      </header>
      <dl className={styles.fields}>
        {columns.map((column, i) => {
          const cell = row[i] ?? null;
          return (
            // biome-ignore lint/suspicious/noArrayIndexKey: column names may repeat.
            <div key={i} className={styles.field}>
              <dt>
                {column.name}
                {column.dataType && <span className={styles.type}>{column.dataType}</span>}
              </dt>
              <dd data-kind={cellKind(cell, column)}>{detailText(cell, column)}</dd>
            </div>
          );
        })}
      </dl>
    </aside>
  );
}

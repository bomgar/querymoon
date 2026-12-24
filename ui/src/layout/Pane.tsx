import type { ReactNode } from "react";
import styles from "./Pane.module.css";
import type { PaneId } from "./PaneNavigation";

export type PaneProps = {
  /** Shown in the pane header and used as the accessible region name. */
  title: string;
  pane?: PaneId;
  /** Secondary information shown at the right of the header. */
  detail?: ReactNode;
  children?: ReactNode;
};

/** A titled region of the main window. */
export function Pane({ pane, title, detail, children }: PaneProps) {
  return (
    <section data-pane={pane} tabIndex={-1} className={styles.pane} aria-label={title}>
      <header className={styles.header}>
        <span>{title}</span>
        {detail !== undefined && <span className={styles.detail}>{detail}</span>}
      </header>
      <div className={styles.body}>{children}</div>
    </section>
  );
}

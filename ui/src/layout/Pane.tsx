import { type ReactNode, useLayoutEffect, useRef } from "react";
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
  const region = useRef<HTMLElement>(null);
  // A user can enter Results while a statement is running. Hand focus to
  // the grid or plan when it arrives only if the user is still waiting here.
  useLayoutEffect(() => {
    const element = region.current;
    if (element && element === document.activeElement) {
      element.querySelector<HTMLElement>("[data-pane-target]")?.focus({ preventScroll: true });
    }
  });
  return (
    <section ref={region} data-pane={pane} tabIndex={-1} className={styles.pane} aria-label={title}>
      <header className={styles.header}>
        <span>{title}</span>
        {detail !== undefined && <span className={styles.detail}>{detail}</span>}
      </header>
      <div className={styles.body}>{children}</div>
    </section>
  );
}

import { type ReactNode, useLayoutEffect, useRef } from "react";
import styles from "./Pane.module.css";
import type { PaneId } from "./PaneNavigation";

export type PaneProps = {
  /** Shown in the pane header and used as the accessible region name. */
  title: string;
  pane?: PaneId;
  /** Secondary information shown at the right of the header. */
  detail?: ReactNode;
  /** Buttons at the right end of the header. */
  actions?: ReactNode;
  children?: ReactNode;
};

/** A titled region of the main window. */
export function Pane({ pane, title, detail, actions, children }: PaneProps) {
  const region = useRef<HTMLElement>(null);
  // Read before the commit: removing the focused element moves focus to the body.
  const hadFocus = region.current?.contains(document.activeElement);
  // Keep focus in the pane when its focused content goes away (the next
  // statement of a run, Neovim exiting), and hand it to the grid or plan once
  // that arrives. Never take focus the user has moved elsewhere.
  useLayoutEffect(() => {
    const element = region.current;
    const focused = document.activeElement;
    const lost = hadFocus && (focused === null || focused === document.body);
    if (element && (lost || focused === element)) {
      const target = element.querySelector<HTMLElement>("[data-pane-target]") ?? element;
      target.focus({ preventScroll: true });
    }
  });
  return (
    <section ref={region} data-pane={pane} tabIndex={-1} className={styles.pane} aria-label={title}>
      <header className={styles.header}>
        <span className={styles.title}>{title}</span>
        {detail !== undefined && <span className={styles.detail}>{detail}</span>}
        {actions !== undefined && <div className={styles.actions}>{actions}</div>}
      </header>
      <div className={styles.body}>{children}</div>
    </section>
  );
}

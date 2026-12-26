import * as Dialog from "@radix-ui/react-dialog";
import { type ReactNode, useEffect, useRef } from "react";
import { useRestoreFocus } from "../focus";
import styles from "./Modal.module.css";

/** Controlled by the caller, including prompts without a persistent trigger. */
export function Modal({
  title,
  onClose,
  onOpenAutoFocus,
  unprompted = false,
  children,
}: {
  title: string;
  onClose: () => void;
  onOpenAutoFocus?: (event: Event) => void;
  /**
   * It opens by itself, maybe while the user types: no control has the focus
   * at first, and only the dialog's own buttons close it.
   */
  unprompted?: boolean;
  children: ReactNode;
}) {
  const content = useRef<HTMLDivElement>(null);
  const lastControl = useRef<HTMLElement | null>(null);
  useRestoreFocus();
  useEffect(() => {
    const dialog = content.current;
    if (!dialog || dialog.closest('[aria-hidden="true"]')) {
      return;
    }
    const active = document.activeElement;
    const last = lastControl.current;
    // A disabled control can drop focus to the body, outside Radix's Tab
    // handler. Keep focus in the dialog until the control is available again.
    if (last && dialog.contains(last)) {
      if (last.matches(":disabled")) {
        if (active === last || active === document.body) {
          dialog.focus();
        }
      } else if (active === dialog) {
        last.focus();
      }
    } else if (active === dialog && !unprompted) {
      // The form may arrive after Radix focused the loading container.
      dialog
        .querySelector<HTMLElement>(
          "input:enabled, select:enabled, textarea:enabled, button:enabled",
        )
        ?.focus();
    }
  });

  return (
    <Dialog.Root open onOpenChange={(open) => !open && !unprompted && onClose()}>
      <Dialog.Portal>
        {/* Keep our backdrop so dismissal happens on click, and avoid injecting
            scroll-lock styles under the app's strict content security policy. */}
        {/* biome-ignore lint/a11y/noStaticElementInteractions: Escape also closes the dialog */}
        {/* biome-ignore lint/a11y/useKeyWithClickEvents: Radix handles Escape */}
        <div
          className={styles.backdrop}
          data-testid="modal-backdrop"
          onClick={(event) => event.target === event.currentTarget && !unprompted && onClose()}
        >
          <Dialog.Content
            ref={content}
            className={styles.modal}
            aria-modal="true"
            aria-describedby={undefined}
            onFocusCapture={(event) => {
              if (event.target !== event.currentTarget) {
                lastControl.current = event.target;
              }
            }}
            onOpenAutoFocus={(event) => {
              if (unprompted) {
                event.preventDefault();
                content.current?.focus();
              }
              onOpenAutoFocus?.(event);
            }}
            onPointerDownOutside={(event) => event.preventDefault()}
          >
            <Dialog.Title className={styles.title}>{title}</Dialog.Title>
            {children}
          </Dialog.Content>
        </div>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

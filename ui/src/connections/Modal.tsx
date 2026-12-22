import * as Dialog from "@radix-ui/react-dialog";
import { type ReactNode, useEffect, useRef } from "react";
import { useRestoreFocus } from "../focus";

/** Controlled by the caller, including prompts without a persistent trigger. */
export function Modal({
  title,
  onClose,
  onOpenAutoFocus,
  children,
}: {
  title: string;
  onClose: () => void;
  onOpenAutoFocus?: (event: Event) => void;
  children: ReactNode;
}) {
  const content = useRef<HTMLDivElement>(null);
  useRestoreFocus();
  // Radix focuses the container when the form is still loading. Once controls
  // arrive, hand it off without stealing focus from a user or a stacked prompt.
  useEffect(() => {
    const dialog = content.current;
    if (dialog && document.activeElement === dialog) {
      dialog
        .querySelector<HTMLElement>(
          "input:enabled, select:enabled, textarea:enabled, button:enabled",
        )
        ?.focus();
    }
  });

  return (
    <Dialog.Root open onOpenChange={(open) => !open && onClose()}>
      <Dialog.Portal>
        {/* Keep our backdrop so dismissal happens on click, and avoid injecting
            scroll-lock styles under the app's strict content security policy. */}
        {/* biome-ignore lint/a11y/noStaticElementInteractions: Escape also closes the dialog */}
        {/* biome-ignore lint/a11y/useKeyWithClickEvents: Radix handles Escape */}
        <div
          className="modal-backdrop"
          data-testid="modal-backdrop"
          onClick={(event) => event.target === event.currentTarget && onClose()}
        >
          <Dialog.Content
            ref={content}
            className="modal"
            aria-modal="true"
            aria-describedby={undefined}
            onOpenAutoFocus={onOpenAutoFocus}
            onPointerDownOutside={(event) => event.preventDefault()}
          >
            <Dialog.Title className="modal-title">{title}</Dialog.Title>
            {children}
          </Dialog.Content>
        </div>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

import { useEffect, useRef } from "react";

/**
 * Remembers the focused element when the component mounts and gives focus back
 * to it on unmount, if it is still in the document and focus was lost (went
 * away with the component) rather than moved somewhere on purpose.
 */
export function useRestoreFocus() {
  // Kept across StrictMode's simulated remount (focus has moved inside by then).
  const previous = useRef<Element | null | undefined>(undefined);
  useEffect(() => {
    if (previous.current === undefined) {
      previous.current = document.activeElement;
    }
    return () => {
      const target = previous.current;
      const lost = document.activeElement === null || document.activeElement === document.body;
      if (lost && target instanceof HTMLElement && target.isConnected) {
        target.focus();
      }
    };
  }, []);
}

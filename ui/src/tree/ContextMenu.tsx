import { useEffect, useRef } from "react";
import { useRestoreFocus } from "../focus";

export type MenuItem = {
  label: string;
  onSelect: () => void;
  danger?: boolean;
  /** The entry's keyboard shortcut, shown next to its label. */
  shortcut?: string;
};

/**
 * A small context menu at a screen position; closes on outside click or Escape
 * and gives focus back to where it was (so a dialog opened from it returns
 * focus there too).
 *
 * Outside clicks are seen as `pointerdown` in the capture phase: the editor
 * cancels its `pointerdown`, which suppresses the `mousedown` that would follow,
 * and a handler stopping propagation must not keep the menu open either.
 */
export function ContextMenu({
  x,
  y,
  items,
  onClose,
}: {
  x: number;
  y: number;
  items: MenuItem[];
  onClose: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useRestoreFocus();
  useEffect(() => {
    ref.current?.querySelector<HTMLButtonElement>("button")?.focus();
    const onPointer = (event: PointerEvent) => {
      if (!ref.current?.contains(event.target as Node)) {
        onClose();
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    document.addEventListener("pointerdown", onPointer, true);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer, true);
      document.removeEventListener("keydown", onKey);
    };
  }, [onClose]);
  return (
    <div ref={ref} className="context-menu" role="menu" style={{ left: x, top: y }}>
      {items.map((item) => (
        <button
          key={item.label}
          type="button"
          role="menuitem"
          className={item.danger ? "context-menu-item danger" : "context-menu-item"}
          onClick={() => {
            onClose();
            item.onSelect();
          }}
        >
          {item.label}
          {item.shortcut && (
            <span className="context-menu-shortcut" aria-hidden="true">
              {item.shortcut}
            </span>
          )}
        </button>
      ))}
    </div>
  );
}

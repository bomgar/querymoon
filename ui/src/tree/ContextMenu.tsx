import { Fragment, useEffect, useRef, useState } from "react";
import { describeError } from "../errorForwarding";
import { useRestoreFocus } from "../focus";

export type MenuItem = {
  label: string;
  onSelect?: () => void;
  danger?: boolean;
  /** The entry's keyboard shortcut, shown next to its label. */
  shortcut?: string;
  /** Shown but not choosable (e.g. "no SQL files"). */
  disabled?: boolean;
  /** Items of a submenu, loaded when it opens (on hover or click). */
  submenu?: () => Promise<MenuItem[]>;
};

/** Items that belong together; a menu draws a line between its groups. */
export type MenuGroup = MenuItem[];

/** A submenu's state: which item opened it, where, and its items. */
type Open = {
  label: string;
  x: number;
  y: number;
  items: MenuItem[] | null;
  /** Move focus into it once loaded (opened with a click or the keyboard). */
  focus: boolean;
};

/**
 * A small context menu at a screen position; closes on outside click or Escape
 * and gives focus back to where it was (so a dialog opened from it returns
 * focus there too). Its items come in groups, separated by a line (empty
 * groups are left out). Items may open a submenu to their right.
 *
 * Outside clicks are seen as `pointerdown` in the capture phase: the editor
 * cancels its `pointerdown`, which suppresses the `mousedown` that would follow,
 * and a handler stopping propagation must not keep the menu open either.
 */
export function ContextMenu({
  x,
  y,
  groups,
  onClose,
}: {
  x: number;
  y: number;
  groups: MenuGroup[];
  onClose: () => void;
}) {
  const shown = groups.filter((group) => group.length > 0);
  const items = shown.flat();
  const ref = useRef<HTMLDivElement>(null);
  const submenuRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState<Open | null>(null);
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
  useEffect(() => {
    if (open?.focus && open.items) {
      submenuRef.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
    }
  }, [open]);

  const openSubmenu = (item: MenuItem, button: HTMLElement, focus: boolean) => {
    if (!item.submenu) {
      setOpen(null);
      return;
    }
    if (open?.label === item.label) {
      if (focus && !open.focus) {
        setOpen({ ...open, focus });
      }
      return;
    }
    const rect = button.getBoundingClientRect();
    const label = item.label;
    setOpen({ label, x: rect.right, y: rect.top, items: null, focus });
    item.submenu().then(
      (loaded) => setOpen((o) => (o?.label === label ? { ...o, items: loaded } : o)),
      (err: unknown) =>
        setOpen((o) =>
          o?.label === label ? { ...o, items: [{ label: describeError(err), disabled: true }] } : o,
        ),
    );
  };

  const button = (item: MenuItem, parent: MenuItem | null) => (
    <button
      key={item.label}
      type="button"
      role="menuitem"
      disabled={item.disabled}
      aria-haspopup={item.submenu ? "menu" : undefined}
      aria-expanded={item.submenu ? open?.label === item.label : undefined}
      className={[
        "context-menu-item",
        item.danger ? "danger" : "",
        item.submenu ? "has-submenu" : "",
      ]
        .filter((c) => c !== "")
        .join(" ")}
      onMouseEnter={(event) => {
        if (parent === null) {
          openSubmenu(item, event.currentTarget, false);
        }
      }}
      onKeyDown={(event) => {
        if (item.submenu && event.key === "ArrowRight") {
          event.preventDefault();
          openSubmenu(item, event.currentTarget, true);
        } else if (parent !== null && event.key === "ArrowLeft") {
          event.preventDefault();
          setOpen(null);
          ref.current
            ?.querySelector<HTMLButtonElement>(":scope > button[aria-expanded='true']")
            ?.focus();
        }
      }}
      onClick={(event) => {
        if (item.submenu) {
          openSubmenu(item, event.currentTarget, true);
          return;
        }
        onClose();
        item.onSelect?.();
      }}
    >
      {item.label}
      {item.shortcut && (
        <span className="context-menu-shortcut" aria-hidden="true">
          {item.shortcut}
        </span>
      )}
    </button>
  );

  return (
    <div ref={ref} className="context-menu" role="menu" style={{ left: x, top: y }}>
      {shown.map((group, i) => (
        <Fragment key={group[0]?.label}>
          {i > 0 && <hr className="context-menu-separator" />}
          {group.map((item) => button(item, null))}
        </Fragment>
      ))}
      {open && (
        <div
          ref={submenuRef}
          className="context-menu"
          role="menu"
          aria-label={open.label}
          style={{ left: open.x, top: open.y }}
        >
          {open.items === null ? (
            <span className="context-menu-item disabled">Loading…</span>
          ) : (
            open.items.map((item) =>
              button(item, items.find((i) => i.label === open.label) ?? null),
            )
          )}
        </div>
      )}
    </div>
  );
}

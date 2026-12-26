import * as Menu from "@radix-ui/react-menu";
import { IconChevronRight } from "@tabler/icons-react";
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { describeError } from "../errorForwarding";
import { useRestoreFocus } from "../focus";
import styles from "./ContextMenu.module.css";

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

const placement = {
  className: styles.menu,
  collisionPadding: 5,
  sticky: "always",
  loop: true,
} as const;

function focusFirst(menu: HTMLElement | null) {
  menu?.querySelector<HTMLElement>('[role="menuitem"]:not([data-disabled])')?.focus();
}

/** One controlled menu per view. The anchor can be a pointer or a virtual row. */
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
  const anchor = useMemo(
    () => ({
      current: { getBoundingClientRect: () => new DOMRect(x, y, 0, 0) },
    }),
    [x, y],
  );
  const content = useRef<HTMLDivElement>(null);
  const initialFocus = useRef(true);
  useRestoreFocus();
  useEffect(() => {
    // The editor cancels pointerdown and can stop it before Radix sees it.
    const outside = (event: PointerEvent) => {
      if (!(event.target instanceof Element && event.target.closest(`.${styles.menu}`))) onClose();
    };
    document.addEventListener("pointerdown", outside, true);
    return () => document.removeEventListener("pointerdown", outside, true);
  }, [onClose]);

  return (
    <Menu.Root open modal={false} onOpenChange={(open) => !open && onClose()}>
      <Menu.Anchor virtualRef={anchor} />
      <Menu.Portal>
        <Menu.Content
          {...placement}
          ref={content}
          side="right"
          align="start"
          onEntryFocus={(event) => {
            event.preventDefault();
            // Radix also focuses the menu when the pointer leaves an item for a divider.
            if (initialFocus.current) {
              initialFocus.current = false;
              focusFirst(content.current);
            }
          }}
          onPointerDownOutside={(event) => event.preventDefault()}
          onCloseAutoFocus={(event) => event.preventDefault()}
        >
          {groups
            .filter((group) => group.length)
            .map((group, i) => (
              <Fragment key={group[0]?.label}>
                {i > 0 && <Menu.Separator className={styles.separator} />}
                <Items items={group} onClose={onClose} />
              </Fragment>
            ))}
        </Menu.Content>
      </Menu.Portal>
    </Menu.Root>
  );
}

function Items({ items, onClose }: { items: MenuItem[]; onClose: () => void }) {
  return items.map((item) =>
    item.submenu ? (
      <Submenu
        key={item.label}
        label={item.label}
        disabled={item.disabled}
        load={item.submenu}
        onClose={onClose}
      />
    ) : (
      <Menu.Item
        className={item.danger ? `${styles.item} ${styles.danger}` : styles.item}
        key={item.label}
        disabled={item.disabled}
        textValue={item.label}
        onSelect={(event) => {
          // Unmount in the same commit that opens a dialog so it inherits our focus target.
          event.preventDefault();
          onClose();
          item.onSelect?.();
        }}
      >
        {item.label}
        {item.shortcut && (
          <span className={styles.shortcut} aria-hidden="true">
            {item.shortcut}
          </span>
        )}
      </Menu.Item>
    ),
  );
}

function Submenu({
  label,
  disabled,
  load,
  onClose,
}: {
  label: string;
  disabled?: boolean;
  load: () => Promise<MenuItem[]>;
  onClose: () => void;
}) {
  const [items, setItems] = useState<MenuItem[] | null>(null);
  const [open, setOpen] = useState(false);
  const content = useRef<HTMLDivElement>(null);
  const request = useRef(0);
  const clicked = useRef(false);

  function change(next: boolean) {
    if (next === open) return;
    setOpen(next);
    const id = ++request.current;
    setItems(null);
    if (!next) {
      clicked.current = false;
      return;
    }
    load().then(
      (result) => {
        if (id === request.current) setItems(result);
      },
      (error) => {
        if (id === request.current) setItems([{ label: describeError(error), disabled: true }]);
      },
    );
  }

  useEffect(() => {
    // Keyboard entry focuses the loading menu. A hover alone leaves focus outside.
    if (open && clicked.current) content.current?.focus();
    if (items && document.activeElement === content.current) focusFirst(content.current);
  }, [open, items]);

  return (
    <Menu.Sub open={open} onOpenChange={change}>
      <Menu.SubTrigger
        className={styles.item}
        disabled={disabled}
        onClick={(event) => {
          if (disabled) return;
          clicked.current = true;
          if (open) {
            event.preventDefault();
            content.current?.focus();
            focusFirst(content.current);
          }
        }}
      >
        {label}
        <IconChevronRight className={styles.arrow} size={12} aria-hidden="true" />
      </Menu.SubTrigger>
      <Menu.Portal>
        <Menu.SubContent {...placement} ref={content}>
          {items ? (
            <Items items={items} onClose={onClose} />
          ) : (
            <Menu.Item disabled className={styles.item}>
              Loading…
            </Menu.Item>
          )}
        </Menu.SubContent>
      </Menu.Portal>
    </Menu.Sub>
  );
}

import { createContext, type KeyboardEvent, type ReactNode, useRef } from "react";
import type { PaneShortcuts } from "../backend";

export type PaneId = "tree" | "editor" | "results";
type Action = keyof PaneShortcuts;
export const PaneBindings = createContext<PaneShortcuts | undefined>(undefined);

const directions: Record<PaneId, Partial<Record<Action, PaneId>>> = {
  tree: {},
  editor: { left: "tree", down: "results" },
  results: { left: "tree", up: "editor" },
};

function paneOf(target: EventTarget): PaneId | undefined {
  if (!(target instanceof HTMLElement)) return;
  const pane = target.closest<HTMLElement>("[data-pane]")?.dataset.pane;
  if (pane === "tree" || pane === "editor" || pane === "results") return pane;
}

function shortcut(event: KeyboardEvent) {
  // Ctrl can turn letters into control characters in WebKit.
  const key = /^[a-z]$/i.test(event.key)
    ? event.key.toUpperCase()
    : event.code?.match(/^Key([A-Z])$/)?.[1];
  if (
    !key ||
    event.key === "Dead" ||
    event.nativeEvent.isComposing ||
    event.getModifierState("AltGraph")
  )
    return;
  return [
    event.ctrlKey && "Ctrl",
    event.altKey && "Alt",
    event.metaKey && "Cmd",
    event.shiftKey && "Shift",
    key,
  ]
    .filter(Boolean)
    .join("+");
}

export function PaneNavigation({
  bindings,
  children,
  className,
}: {
  bindings?: PaneShortcuts;
  children: ReactNode;
  className?: string;
}) {
  const history = useRef<{ current?: PaneId; previous?: PaneId; right: PaneId }>({
    right: "editor",
  });

  function remember(pane: PaneId | undefined) {
    const state = history.current;
    if (!pane || state.current === pane) return;
    state.previous = state.current;
    state.current = pane;
    if (pane !== "tree") state.right = pane;
  }

  function navigate(event: KeyboardEvent<HTMLDivElement>) {
    if (!bindings || event.defaultPrevented || !(event.target instanceof HTMLElement)) return;
    if (!event.ctrlKey && !event.altKey && !event.metaKey) return;
    const source = paneOf(event.target);
    if (
      !source ||
      event.target.closest(
        "input, select, textarea:not([data-pane-target]), [contenteditable=true]",
      )
    )
      return;
    const chord = shortcut(event);
    if (!chord) return;
    const action = (Object.keys(bindings) as Action[]).find((key) => bindings[key] === chord);
    if (!action || document.querySelector('[role="dialog"], [role="alertdialog"], [role="menu"]'))
      return;

    // Consume bound keys even at an edge, before local handlers or Neovim see them.
    event.preventDefault();
    event.stopPropagation();
    if (event.repeat) return;
    const destination =
      action === "previous"
        ? history.current.previous
        : action === "right" && source === "tree"
          ? history.current.right
          : directions[source][action];
    if (!destination) return;
    const pane = event.currentTarget.querySelector<HTMLElement>(`[data-pane="${destination}"]`);
    // Empty results and a stopped editor still have a focusable region.
    (pane?.querySelector<HTMLElement>("[data-pane-target]") ?? pane)?.focus({
      preventScroll: true,
    });
  }

  return (
    <PaneBindings.Provider value={bindings}>
      <div
        className={className}
        onFocusCapture={(event) => remember(paneOf(event.target))}
        onKeyDownCapture={navigate}
      >
        {children}
      </div>
    </PaneBindings.Provider>
  );
}

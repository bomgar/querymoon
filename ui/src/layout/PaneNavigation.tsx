import { createContext, type ReactNode, useEffect, useRef } from "react";
import type { PaneShortcuts } from "../backend";
import { isMac } from "../platform";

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

/** Whether nothing has focus, e.g. because the focused element was removed. */
function isUnfocused(target: EventTarget | null) {
  return target === document.body || target === document.documentElement;
}

function letterOf(event: KeyboardEvent) {
  if (/^[a-z]$/i.test(event.key)) return event.key.toUpperCase();
  // The physical key stands in when the typed character cannot name a letter:
  // Ctrl can produce control characters in WebKit, other scripts have no Latin
  // letters, and Option on macOS composes any character or starts a dead key.
  // Otherwise punctuation is its own key (Alt+; is not Alt+P on Colemak).
  const composed = isMac && event.altKey;
  if (!composed && (event.key === "Dead" || /^[ -~]$/.test(event.key))) return;
  return event.code?.match(/^Key([A-Z])$/)?.[1];
}

function shortcut(event: KeyboardEvent) {
  const key = letterOf(event);
  if (!key || event.isComposing || event.getModifierState("AltGraph")) return;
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
  const root = useRef<HTMLDivElement>(null);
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

  // On the window: keys go to the body, outside every pane, when nothing has focus.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `remember` only uses a ref.
  useEffect(() => {
    if (!bindings) return;
    const navigate = (event: KeyboardEvent) => {
      const { target } = event;
      if (event.defaultPrevented || !(target instanceof HTMLElement)) return;
      if (!event.ctrlKey && !event.altKey && !event.metaKey) return;
      const source = isUnfocused(target) ? (history.current.current ?? "editor") : paneOf(target);
      if (
        !source ||
        target.closest("input, select, textarea:not([data-pane-target]), [contenteditable=true]")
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
      remember(source);
      const destination =
        action === "previous"
          ? history.current.previous
          : action === "right" && source === "tree"
            ? history.current.right
            : directions[source][action];
      if (!destination) return;
      const pane = root.current?.querySelector<HTMLElement>(`[data-pane="${destination}"]`);
      // Empty results and a stopped editor still have a focusable region.
      (pane?.querySelector<HTMLElement>("[data-pane-target]") ?? pane)?.focus({
        preventScroll: true,
      });
    };
    window.addEventListener("keydown", navigate, true);
    return () => window.removeEventListener("keydown", navigate, true);
  }, [bindings]);

  return (
    <PaneBindings.Provider value={bindings}>
      <div
        ref={root}
        className={className}
        onFocusCapture={(event) => remember(paneOf(event.target))}
      >
        {children}
      </div>
    </PaneBindings.Provider>
  );
}

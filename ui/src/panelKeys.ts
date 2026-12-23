export const keys = {
  ArrowDown: "j",
  ArrowUp: "k",
  ArrowLeft: "h",
  ArrowRight: "l",
  Home: "gg",
  End: "G",
  Enter: "o",
  ContextMenu: "m",
  copy: "y",
  help: "?",
  down: "Ctrl+d",
  up: "Ctrl+u",
} as const;

type Key = {
  key: string;
  ctrlKey: boolean;
  shiftKey?: boolean;
  altKey?: boolean;
  metaKey?: boolean;
};

/** Normalize single strokes. Each view owns its pending sequence until blur. */
export function panelKey(event: Key) {
  if (event.altKey || event.metaKey) return "";
  if (event.ctrlKey) return `Ctrl+${event.key}`;
  if (event.key === "F10" && event.shiftKey) return "ContextMenu";
  switch (event.key) {
    case keys.ArrowDown:
      return "ArrowDown";
    case keys.ArrowUp:
      return "ArrowUp";
    case keys.ArrowLeft:
      return "ArrowLeft";
    case keys.ArrowRight:
      return "ArrowRight";
    case keys.End:
      return "End";
    case keys.Enter:
      return "Enter";
    case keys.ContextMenu:
      return "ContextMenu";
    default:
      return event.key;
  }
}

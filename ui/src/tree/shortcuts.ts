/** The OS shortcuts of the connection tree (besides navigation and search). */
export type TreeShortcut = "copy" | "cut" | "paste" | "rename" | "delete";

type KeyLike = {
  key: string;
  code?: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
};

/** The letter of a key, also on layouts without Latin letters (by its physical key). */
function letterOf(e: KeyLike): string {
  if (/^[a-z]$/i.test(e.key)) {
    return e.key.toLowerCase();
  }
  return /^Key[A-Z]$/.test(e.code ?? "") ? (e.code ?? "").slice(3).toLowerCase() : "";
}

/**
 * The tree shortcut a key event is, if any: Ctrl (Cmd on macOS) + C / X / V copies,
 * cuts and pastes, F2 renames, Delete (also Cmd+Backspace on macOS) deletes.
 */
export function treeShortcut(e: KeyLike, isMac: boolean): TreeShortcut | null {
  if (e.altKey || e.shiftKey) {
    return null;
  }
  const command = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (command) {
    if (isMac && e.key === "Backspace") {
      return "delete";
    }
    const letters: Record<string, TreeShortcut> = { c: "copy", x: "cut", v: "paste" };
    return letters[letterOf(e)] ?? null;
  }
  if (e.ctrlKey || e.metaKey) {
    return null;
  }
  if (e.key === "F2") {
    return "rename";
  }
  return e.key === "Delete" ? "delete" : null;
}

/** How a shortcut is shown next to its context menu entry. */
export function shortcutLabel(shortcut: TreeShortcut, isMac: boolean): string {
  const command = isMac ? "⌘" : "Ctrl+";
  switch (shortcut) {
    case "copy":
      return `${command}C`;
    case "cut":
      return `${command}X`;
    case "paste":
      return `${command}V`;
    case "rename":
      return "F2";
    case "delete":
      return isMac ? "⌘⌫" : "Delete";
  }
}

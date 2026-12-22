/** The parts of a keyboard event needed to translate it. */
export type KeyLike = {
  key: string;
  /** The physical key, e.g. `KeyH`. */
  code?: string;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
  /** AltGr held (e.g. `@` on German layouts reports Ctrl+Alt). */
  altGraph?: boolean;
  isComposing?: boolean;
};

const NAMED: Record<string, string> = {
  Enter: "CR",
  Escape: "Esc",
  Backspace: "BS",
  Tab: "Tab",
  Delete: "Del",
  Insert: "Insert",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
};

const IGNORED = new Set([
  "Shift",
  "Control",
  "Alt",
  "AltGraph",
  "Meta",
  "CapsLock",
  "NumLock",
  "ScrollLock",
  "Dead",
  "Process",
  "Unidentified",
  "Compose",
]);

function namedKey(key: string): string | undefined {
  return NAMED[key] ?? (/^F([1-9]|1[0-2])$/.test(key) ? key : undefined);
}

/**
 * Whether a key event is a macOS app shortcut that belongs to the app menu: Cmd+Q
 * (quit), Cmd+H (hide), Cmd+Option+H (hide others), Cmd+M (minimize), Ctrl+Cmd+F
 * (full screen). The webview only passes a shortcut on to the menu if the page does
 * not handle it. Always false on other platforms.
 */
function isMacMenuShortcut(e: KeyLike, isMac: boolean): boolean {
  if (!isMac || !e.metaKey || e.shiftKey) {
    return false;
  }
  // Ctrl and Option can change the character (e.g. to `˙`), so compare the
  // physical key.
  if (e.ctrlKey) {
    return !e.altKey && e.code === "KeyF";
  }
  if (e.altKey) {
    return e.code === "KeyH";
  }
  return ["q", "h", "m"].includes(e.key.toLowerCase());
}

/**
 * Translates a key event into Neovim key notation for `nvim_input`, or null if
 * the event produces no input (modifier alone, composition in progress, ...).
 * On macOS, Option+key types characters, so Option is not treated as Meta for
 * printable keys, and the app menu's shortcuts are left to the menu.
 */
export function toNvimKey(e: KeyLike, isMac = false): string | null {
  if (e.isComposing || IGNORED.has(e.key) || isMacMenuShortcut(e, isMac)) {
    return null;
  }
  const ctrl = e.ctrlKey && !e.altGraph;
  const alt = e.altKey && !e.altGraph;
  const named = namedKey(e.key);
  if (named) {
    const mods = `${ctrl ? "C-" : ""}${alt ? "M-" : ""}${e.metaKey ? "D-" : ""}${e.shiftKey ? "S-" : ""}`;
    return `<${mods}${named}>`;
  }
  if ([...e.key].length !== 1) {
    return null;
  }
  // Shift is already reflected in the character itself.
  const meta = alt && !isMac;
  const mods = `${ctrl ? "C-" : ""}${meta ? "M-" : ""}${e.metaKey ? "D-" : ""}`;
  if (!mods) {
    return e.key === "<" ? "<lt>" : e.key;
  }
  const name = e.key === "<" ? "lt" : e.key === " " ? "Space" : e.key;
  return `<${mods}${name}>`;
}

/** Escapes typed text for `nvim_input` (only `<` is special). */
export function escapeText(text: string): string {
  return text.replaceAll("<", "<lt>");
}

/**
 * Whether a key event is the platform's terminal paste shortcut: Ctrl+Shift+V or
 * Shift+Insert on Linux, Cmd+V on macOS. With bracketed paste on, these paste the
 * clipboard instead of being sent as keys.
 */
export function isPasteShortcut(e: KeyLike, isMac = false): boolean {
  if (e.isComposing || e.altKey || e.altGraph) {
    return false;
  }
  const v = e.key.toLowerCase() === "v";
  if (isMac) {
    return v && e.metaKey && !e.ctrlKey && !e.shiftKey;
  }
  if (e.metaKey) {
    return false;
  }
  return (v && e.ctrlKey && e.shiftKey) || (e.key === "Insert" && e.shiftKey && !e.ctrlKey);
}

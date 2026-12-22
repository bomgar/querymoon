import { describe, expect, it } from "vitest";
import { escapeText, isPasteShortcut, type KeyLike, toNvimKey } from "./keys";

function key(k: string, mods: Partial<KeyLike> = {}): KeyLike {
  return { key: k, ctrlKey: false, altKey: false, metaKey: false, shiftKey: false, ...mods };
}

describe("toNvimKey", () => {
  it("passes printable characters through", () => {
    expect(toNvimKey(key("a"))).toBe("a");
    expect(toNvimKey(key("A", { shiftKey: true }))).toBe("A");
    expect(toNvimKey(key("ä"))).toBe("ä");
    expect(toNvimKey(key(" "))).toBe(" ");
  });

  it("escapes <", () => {
    expect(toNvimKey(key("<"))).toBe("<lt>");
    expect(toNvimKey(key("<", { ctrlKey: true }))).toBe("<C-lt>");
  });

  it("maps named keys with all modifiers including shift", () => {
    expect(toNvimKey(key("Enter"))).toBe("<CR>");
    expect(toNvimKey(key("Escape"))).toBe("<Esc>");
    expect(toNvimKey(key("Tab", { shiftKey: true }))).toBe("<S-Tab>");
    expect(toNvimKey(key("ArrowLeft", { ctrlKey: true, altKey: true }))).toBe("<C-M-Left>");
    expect(toNvimKey(key("F5", { metaKey: true }))).toBe("<D-F5>");
    expect(toNvimKey(key("F12"))).toBe("<F12>");
  });

  it("adds modifiers to characters but not shift", () => {
    expect(toNvimKey(key("w", { ctrlKey: true }))).toBe("<C-w>");
    expect(toNvimKey(key("x", { altKey: true }))).toBe("<M-x>");
    expect(toNvimKey(key("S", { ctrlKey: true, shiftKey: true }))).toBe("<C-S>");
    expect(toNvimKey(key(" ", { ctrlKey: true }))).toBe("<C-Space>");
    expect(toNvimKey(key("s", { metaKey: true }))).toBe("<D-s>");
  });

  it("treats AltGr combinations as plain characters", () => {
    expect(toNvimKey(key("@", { ctrlKey: true, altKey: true, altGraph: true }))).toBe("@");
  });

  it("lets Option type characters on macOS", () => {
    expect(toNvimKey(key("å", { altKey: true }), true)).toBe("å");
    expect(toNvimKey(key("ArrowLeft", { altKey: true }), true)).toBe("<M-Left>");
  });

  it("leaves the app menu's shortcuts to the menu on macOS", () => {
    for (const k of ["q", "Q", "h", "m"]) {
      expect(toNvimKey(key(k, { metaKey: true }), true)).toBeNull();
    }
    const hideOthers = key("˙", { code: "KeyH", metaKey: true, altKey: true });
    expect(toNvimKey(hideOthers, true)).toBeNull();
    const fullScreen = key("f", { code: "KeyF", metaKey: true, ctrlKey: true });
    expect(toNvimKey(fullScreen, true)).toBeNull();
  });

  it("sends other Cmd keys and plain letters to Neovim on macOS", () => {
    expect(toNvimKey(key("s", { metaKey: true }), true)).toBe("<D-s>");
    expect(toNvimKey(key("w", { metaKey: true }), true)).toBe("<D-w>");
    expect(toNvimKey(key("q", { metaKey: true, ctrlKey: true }), true)).toBe("<C-D-q>");
    expect(toNvimKey(key("f", { code: "KeyF", metaKey: true }), true)).toBe("<D-f>");
    expect(toNvimKey(key("f", { code: "KeyF", ctrlKey: true }), true)).toBe("<C-f>");
    expect(toNvimKey(key("q"), true)).toBe("q");
    expect(toNvimKey(key("q", { ctrlKey: true }), true)).toBe("<C-q>");
  });

  it("sends the same keys to Neovim on other platforms", () => {
    for (const k of ["q", "h", "m"]) {
      expect(toNvimKey(key(k, { metaKey: true }))).toBe(`<D-${k}>`);
    }
    const altH = key("h", { code: "KeyH", metaKey: true, altKey: true });
    expect(toNvimKey(altH)).toBe("<M-D-h>");
    const ctrlF = key("f", { code: "KeyF", metaKey: true, ctrlKey: true });
    expect(toNvimKey(ctrlF)).toBe("<C-D-f>");
  });

  it("ignores modifiers alone, composition and unknown named keys", () => {
    for (const k of ["Shift", "Control", "Meta", "Dead", "Process"]) {
      expect(toNvimKey(key(k))).toBeNull();
    }
    expect(toNvimKey(key("a", { isComposing: true }))).toBeNull();
    expect(toNvimKey(key("MediaPlayPause"))).toBeNull();
    expect(toNvimKey(key("F13"))).toBeNull();
  });
});

describe("escapeText", () => {
  it("escapes only <", () => {
    expect(escapeText("a<b>ê")).toBe("a<lt>b>ê");
  });
});

describe("isPasteShortcut", () => {
  it("is Ctrl+Shift+V or Shift+Insert on Linux", () => {
    expect(isPasteShortcut(key("V", { ctrlKey: true, shiftKey: true }))).toBe(true);
    // Caps Lock flips the reported letter.
    expect(isPasteShortcut(key("v", { ctrlKey: true, shiftKey: true }))).toBe(true);
    expect(isPasteShortcut(key("Insert", { shiftKey: true }))).toBe(true);
  });

  it("leaves other Linux combinations to Neovim", () => {
    expect(isPasteShortcut(key("v", { ctrlKey: true }))).toBe(false);
    expect(isPasteShortcut(key("V", { shiftKey: true }))).toBe(false);
    expect(isPasteShortcut(key("V", { ctrlKey: true, shiftKey: true, altKey: true }))).toBe(false);
    expect(isPasteShortcut(key("V", { ctrlKey: true, shiftKey: true, altGraph: true }))).toBe(
      false,
    );
    expect(isPasteShortcut(key("V", { ctrlKey: true, shiftKey: true, metaKey: true }))).toBe(false);
    expect(isPasteShortcut(key("v", { metaKey: true }))).toBe(false);
    expect(isPasteShortcut(key("Insert"))).toBe(false);
    expect(isPasteShortcut(key("Insert", { shiftKey: true, ctrlKey: true }))).toBe(false);
    expect(isPasteShortcut(key("V", { ctrlKey: true, shiftKey: true, isComposing: true }))).toBe(
      false,
    );
  });

  it("is Cmd+V on macOS", () => {
    expect(isPasteShortcut(key("v", { metaKey: true }), true)).toBe(true);
    expect(isPasteShortcut(key("V", { ctrlKey: true, shiftKey: true }), true)).toBe(false);
    expect(isPasteShortcut(key("v", { metaKey: true, shiftKey: true }), true)).toBe(false);
    expect(isPasteShortcut(key("v", { metaKey: true, ctrlKey: true }), true)).toBe(false);
    expect(isPasteShortcut(key("Insert", { shiftKey: true }), true)).toBe(false);
  });
});

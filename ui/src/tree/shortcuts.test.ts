import { describe, expect, it } from "vitest";
import { shortcutLabel, treeShortcut } from "./shortcuts";

const none = { ctrlKey: false, metaKey: false, altKey: false, shiftKey: false };

describe("treeShortcut", () => {
  it("uses Ctrl on Linux and Cmd on macOS for copy, cut and paste", () => {
    for (const [key, shortcut] of [
      ["c", "copy"],
      ["X", "cut"],
      ["v", "paste"],
    ] as const) {
      expect(treeShortcut({ ...none, key, ctrlKey: true }, false)).toBe(shortcut);
      expect(treeShortcut({ ...none, key, metaKey: true }, true)).toBe(shortcut);
      expect(treeShortcut({ ...none, key, metaKey: true }, false)).toBeNull();
      expect(treeShortcut({ ...none, key, ctrlKey: true }, true)).toBeNull();
      expect(treeShortcut({ ...none, key }, false)).toBeNull();
    }
    expect(treeShortcut({ ...none, key: "a", ctrlKey: true }, false)).toBeNull();
  });

  it("finds the letter by physical key on other layouts", () => {
    expect(treeShortcut({ ...none, key: "с", code: "KeyC", ctrlKey: true }, false)).toBe("copy");
    expect(treeShortcut({ ...none, key: "с", code: "Digit1", ctrlKey: true }, false)).toBeNull();
    expect(treeShortcut({ ...none, key: "с", ctrlKey: true }, false)).toBeNull();
  });

  it("renames with F2 and deletes with Delete or Cmd+Backspace on macOS", () => {
    expect(treeShortcut({ ...none, key: "F2" }, false)).toBe("rename");
    expect(treeShortcut({ ...none, key: "Delete" }, false)).toBe("delete");
    expect(treeShortcut({ ...none, key: "Delete" }, true)).toBe("delete");
    expect(treeShortcut({ ...none, key: "Backspace", metaKey: true }, true)).toBe("delete");
    expect(treeShortcut({ ...none, key: "Backspace", ctrlKey: true }, false)).toBeNull();
    expect(treeShortcut({ ...none, key: "Backspace" }, true)).toBeNull();
    expect(treeShortcut({ ...none, key: "F2", ctrlKey: true }, false)).toBeNull();
  });

  it("ignores Shift and Alt combinations", () => {
    expect(treeShortcut({ ...none, key: "v", ctrlKey: true, shiftKey: true }, false)).toBeNull();
    expect(treeShortcut({ ...none, key: "c", ctrlKey: true, altKey: true }, false)).toBeNull();
    expect(treeShortcut({ ...none, key: "Delete", shiftKey: true }, false)).toBeNull();
  });
});

describe("shortcutLabel", () => {
  it("names the keys per platform", () => {
    expect(shortcutLabel("copy", false)).toBe("Ctrl+C");
    expect(shortcutLabel("cut", true)).toBe("⌘X");
    expect(shortcutLabel("paste", false)).toBe("Ctrl+V");
    expect(shortcutLabel("rename", true)).toBe("F2");
    expect(shortcutLabel("delete", false)).toBe("Delete");
    expect(shortcutLabel("delete", true)).toBe("⌘⌫");
  });
});

import { describe, expect, it, vi } from "vitest";
import { applyMonoFont, DEFAULT_FONT, familyList, fontSpecFrom, loadBundledFont } from "./font";

describe("familyList", () => {
  it("puts guifont first, then icon fallbacks, then the bundled font and generics", () => {
    expect(familyList(["Fira Code"], ["FiraCode Nerd Font Mono"])).toBe(
      '"Fira Code", "FiraCode Nerd Font Mono", "JetBrains Mono", ui-monospace, monospace',
    );
  });

  it("uses the bundled font ahead of icon fallbacks without guifont", () => {
    expect(familyList([], ["Symbols Nerd Font Mono"])).toBe(
      '"JetBrains Mono", "Symbols Nerd Font Mono", ui-monospace, monospace',
    );
  });

  it("strips quotes and removes duplicates", () => {
    expect(familyList(['Bad"Name', "JetBrains Mono"], [])).toBe(
      '"BadName", "JetBrains Mono", ui-monospace, monospace',
    );
  });
});

describe("fontSpecFrom", () => {
  it("uses default family and size without settings", () => {
    expect(fontSpecFrom(null)).toEqual(DEFAULT_FONT);
    expect(DEFAULT_FONT.size).toBe(16);
  });

  it("converts points to pixels and keeps linespace", () => {
    expect(fontSpecFrom({ families: ["Mono"], size: 12, linespace: 2 }, ["Icons"])).toEqual({
      family: '"Mono", "Icons", "JetBrains Mono", ui-monospace, monospace',
      size: 16,
      linespace: 2,
    });
  });

  it("keeps the default size when guifont has none", () => {
    expect(fontSpecFrom({ families: [], size: null, linespace: 1 }).size).toBe(DEFAULT_FONT.size);
  });

  it("adds icon fallbacks even without settings", () => {
    expect(fontSpecFrom(null, ["Icons"]).family).toContain('"Icons"');
  });
});

describe("applyMonoFont", () => {
  it("sets the app's monospace font variable", () => {
    const root = document.createElement("div");
    applyMonoFont('"Mono", monospace', root);
    expect(root.style.getPropertyValue("--font-mono")).toBe('"Mono", monospace');
  });
});

describe("loadBundledFont", () => {
  const face = {} as FontFace;

  it("loads all four faces of the bundled font", async () => {
    const load = vi.fn().mockResolvedValue([face]);
    await expect(loadBundledFont({ load })).resolves.toBe(true);
    expect(load.mock.calls.map((c) => c[0])).toEqual([
      '16px "JetBrains Mono"',
      'bold 16px "JetBrains Mono"',
      'italic 16px "JetBrains Mono"',
      'italic bold 16px "JetBrains Mono"',
    ]);
  });

  it("reports false when a face is missing or loading fails", async () => {
    await expect(loadBundledFont({ load: vi.fn().mockResolvedValue([]) })).resolves.toBe(false);
    await expect(loadBundledFont({ load: vi.fn().mockRejectedValue("nope") })).resolves.toBe(false);
  });

  it("reports false without the font API", async () => {
    await expect(loadBundledFont(undefined)).resolves.toBe(false);
  });
});

import type { FontSettings } from "../backend";
import type { FontSpec } from "./renderer";

/** CSS pixels per typographic point (96 dpi / 72). */
const PX_PER_PT = 4 / 3;

/** The bundled font (ui/src/fonts.css): always available, so no other named defaults. */
export const BUNDLED_FAMILY = "JetBrains Mono";

/** CSS generic families, always last (must not be quoted). */
const GENERIC_FAMILIES = "ui-monospace, monospace";

/** 12 points, when `guifont` is not set or has no size. */
const DEFAULT_SIZE_PX = 12 * PX_PER_PT;

/**
 * The CSS font-family list: the text font(s) first (`guifont` families, else the
 * bundled font), then icon fallbacks, then the bundled font (with `guifont`),
 * then generic families. Icon fonts never come first, so they cannot replace the
 * text font.
 */
export function familyList(guifont: string[], iconFallbacks: string[]): string {
  const text =
    guifont.length > 0
      ? [...guifont, ...iconFallbacks, BUNDLED_FAMILY]
      : [BUNDLED_FAMILY, ...iconFallbacks];
  const unique = [...new Set(text.map((f) => f.replaceAll('"', "")))];
  return `${unique.map((f) => `"${f}"`).join(", ")}, ${GENERIC_FAMILIES}`;
}

export const DEFAULT_FONT: FontSpec = {
  family: familyList([], []),
  size: DEFAULT_SIZE_PX,
  linespace: 0,
};

/** Turns Neovim's `guifont` / `linespace` settings and icon fallbacks into a canvas font. */
export function fontSpecFrom(
  settings: FontSettings | null,
  iconFallbacks: string[] = [],
): FontSpec {
  const size =
    settings?.size == null ? DEFAULT_SIZE_PX : Math.round(settings.size * PX_PER_PT * 100) / 100;
  return {
    family: familyList(settings?.families ?? [], iconFallbacks),
    size,
    linespace: settings?.linespace ?? 0,
  };
}

/** The CSS variable the result grid and other monospace text use. */
export const MONO_FONT_VAR = "--font-mono";

/** Makes `family` (the editor's font list) the app's monospace font. */
export function applyMonoFont(family: string, root: HTMLElement = document.documentElement) {
  root.style.setProperty(MONO_FONT_VAR, family);
}

/** The faces of the bundled font the editor draws (regular, bold, italic, bold italic). */
const BUNDLED_FACES = ["", "bold ", "italic ", "italic bold "].map(
  (style) => `${style}${DEFAULT_SIZE_PX}px "${BUNDLED_FAMILY}"`,
);

/**
 * Loads the bundled font's faces. A canvas does not load web fonts by itself
 * and measures with a fallback until they are loaded. Resolves `false` when
 * the font API is missing or a face cannot be loaded (fallback fonts then).
 */
export async function loadBundledFont(
  fonts: Pick<FontFaceSet, "load"> | undefined = document.fonts,
): Promise<boolean> {
  if (!fonts) {
    return false;
  }
  try {
    const loaded = await Promise.all(BUNDLED_FACES.map((face) => fonts.load(face)));
    return loaded.every((faces) => faces.length > 0);
  } catch {
    return false;
  }
}

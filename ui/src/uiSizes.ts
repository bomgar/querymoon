import { createContext, useInsertionEffect, useMemo } from "react";
import { DEFAULT_FONT } from "./editor/font";

/** The text size that the stylesheets are written for, in points and in pixels. */
const BASE_FONT_SIZE = 9.75;
const BASE_PX = 13;
/** The default of `font_size` (crates/app/src/config.rs), until the settings arrive. */
const DEFAULT_FONT_SIZE = 11;
const BASE_ROW_HEIGHT = 22;

/** Sizes that follow `font_size` in `[ui]` and the editor's font, and that code needs besides CSS. */
export type UiSizes = {
  /** Factor from the stylesheet sizes to the configured ones. */
  scale: number;
  /** Height of tree rows, in whole pixels so that rows never blur or drift. */
  rowHeight: number;
  /** The same factor for monospace text in the results, which has the editor's size. */
  monoScale: number;
  /** Height of result rows. They hold monospace cells and UI text in the header. */
  gridRowHeight: number;
};

/** The sizes for a text size in points and the editor's in pixels. */
export function uiSizes(fontSize: number, monoSize: number): UiSizes {
  const scale = fontSize / BASE_FONT_SIZE;
  const monoScale = monoSize / BASE_PX;
  return {
    scale,
    rowHeight: Math.round(BASE_ROW_HEIGHT * scale),
    monoScale,
    gridRowHeight: Math.round(BASE_ROW_HEIGHT * Math.max(scale, monoScale)),
  };
}

export const UiSizesContext = createContext(uiSizes(BASE_FONT_SIZE, BASE_PX));

/** The sizes for `fontSize` and `monoSize`, also set as CSS variables on `root` (see styles.css). */
export function useUiSizes(
  fontSize: number = DEFAULT_FONT_SIZE,
  monoSize: number = DEFAULT_FONT.size,
  root: HTMLElement = document.documentElement,
): UiSizes {
  const sizes = useMemo(() => uiSizes(fontSize, monoSize), [fontSize, monoSize]);
  // Before every layout effect: the rows' effects scroll, which needs the new heights.
  useInsertionEffect(() => {
    root.style.setProperty("--ui-scale", String(sizes.scale));
    root.style.setProperty("--row-height", `${sizes.rowHeight}px`);
    root.style.setProperty("--mono-size", `${monoSize}px`);
    root.style.setProperty("--grid-row-height", `${sizes.gridRowHeight}px`);
  }, [sizes, monoSize, root]);
  return sizes;
}

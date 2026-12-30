import { createContext, useLayoutEffect, useMemo } from "react";

/** The base text size that the stylesheets are written for, in points: 13 px. */
export const DEFAULT_FONT_SIZE = 9.75;
const DEFAULT_ROW_HEIGHT = 22;

/** Sizes that follow `font_size` in `[ui]` and that code needs besides CSS. */
export type UiSizes = {
  /** Factor from the default sizes to the configured ones. */
  scale: number;
  /** Height of tree and result rows, in whole pixels so that rows never blur or drift. */
  rowHeight: number;
};

/** The sizes for a base text size in points. */
export function uiSizes(fontSize: number): UiSizes {
  const scale = fontSize / DEFAULT_FONT_SIZE;
  return { scale, rowHeight: Math.round(DEFAULT_ROW_HEIGHT * scale) };
}

export const UiSizesContext = createContext(uiSizes(DEFAULT_FONT_SIZE));

/** The sizes for `fontSize`, also set as CSS variables on `root` (see styles.css). */
export function useUiSizes(
  fontSize: number = DEFAULT_FONT_SIZE,
  root: HTMLElement = document.documentElement,
): UiSizes {
  const sizes = useMemo(() => uiSizes(fontSize), [fontSize]);
  useLayoutEffect(() => {
    root.style.setProperty("--ui-scale", String(sizes.scale));
    root.style.setProperty("--row-height", `${sizes.rowHeight}px`);
  }, [sizes, root]);
  return sizes;
}

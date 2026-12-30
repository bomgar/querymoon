import { defaultRangeExtractor, type Range, useVirtualizer } from "@tanstack/react-virtual";
import { type RefObject, useCallback, useContext, useLayoutEffect } from "react";
import { UiSizesContext } from "./uiSizes";

/** Keep one extra row mounted for aria-activedescendant or a focused cell editor. */
export function useVirtualRows(
  scroller: RefObject<HTMLDivElement | null>,
  count: number,
  pinned?: number,
  header = 0,
) {
  const { rowHeight } = useContext(UiSizesContext);
  const rangeExtractor = useCallback(
    (range: Range) => {
      const indices = defaultRangeExtractor(range);
      if (
        pinned !== undefined &&
        pinned >= 0 &&
        pinned < range.count &&
        !indices.includes(pinned)
      ) {
        if (pinned < range.startIndex) indices.unshift(pinned);
        else indices.push(pinned);
      }
      return indices;
    },
    [pinned],
  );

  const virtualizer = useVirtualizer({
    count,
    getScrollElement: () => scroller.current,
    estimateSize: () => rowHeight,
    overscan: 10,
    rangeExtractor,
    scrollMargin: header,
    scrollPaddingStart: header,
  });
  // The configured size arrives after the first render, and the virtualizer
  // keeps the row positions it has already calculated.
  useLayoutEffect(() => {
    void rowHeight; // Runs when the height changes.
    virtualizer.measure();
  }, [rowHeight, virtualizer]);
  return virtualizer;
}

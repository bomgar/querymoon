import { defaultRangeExtractor, type Range, useVirtualizer } from "@tanstack/react-virtual";
import { type RefObject, useCallback } from "react";

export const ROW_HEIGHT = 22;
const estimateSize = () => ROW_HEIGHT;

/** Keep one extra row mounted for aria-activedescendant or a focused cell editor. */
export function useVirtualRows(
  scroller: RefObject<HTMLDivElement | null>,
  count: number,
  pinned?: number,
  header = 0,
) {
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

  return useVirtualizer({
    count,
    getScrollElement: () => scroller.current,
    estimateSize,
    overscan: 10,
    rangeExtractor,
    scrollMargin: header,
    scrollPaddingStart: header,
  });
}

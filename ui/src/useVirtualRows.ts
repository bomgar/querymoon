import { defaultRangeExtractor, type Range, useVirtualizer } from "@tanstack/react-virtual";
import { type RefObject, useCallback, useLayoutEffect, useRef } from "react";

/** Keep one extra row mounted for aria-activedescendant or a focused cell editor. */
export function useVirtualRows(
  scroller: RefObject<HTMLDivElement | null>,
  count: number,
  rowHeight: number,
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

  const virtualizer = useVirtualizer({
    count,
    getScrollElement: () => scroller.current,
    estimateSize: () => rowHeight,
    overscan: 10,
    rangeExtractor,
    scrollMargin: header,
    scrollPaddingStart: header,
  });
  // The configured size arrives after the first render and the editor's font can
  // change at any time, but the virtualizer keeps the row positions it has already calculated.
  useLayoutEffect(() => {
    void rowHeight; // Runs when the height changes.
    virtualizer.measure();
  }, [rowHeight, virtualizer]);
  // Then keep the same rows in view. Only once the content has its new height,
  // or the browser would limit the offset to the old one.
  const total = virtualizer.getTotalSize();
  const shownHeight = useRef(rowHeight);
  useLayoutEffect(() => {
    if (shownHeight.current === rowHeight || total !== count * rowHeight) {
      return;
    }
    if (scroller.current) {
      scroller.current.scrollTop *= rowHeight / shownHeight.current;
    }
    shownHeight.current = rowHeight;
  }, [rowHeight, total, count, scroller]);
  return virtualizer;
}

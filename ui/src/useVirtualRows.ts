import { defaultRangeExtractor, type Range, useVirtualizer } from "@tanstack/react-virtual";
import { type RefObject, useCallback, useLayoutEffect, useRef } from "react";
import { isInView, scrollToSpan } from "./scrollSpan";

/** Keep one extra row mounted for aria-activedescendant or a focused cell editor. */
export function useVirtualRows(
  scroller: RefObject<HTMLDivElement | null>,
  count: number,
  rowHeight: number,
  pinned?: number,
  header = 0,
  keep?: number,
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
  // The offset the user sees, from the last scroll event. When the content
  // shrinks, the browser reduces `scrollTop` before an effect can read it.
  const offset = useRef(0);
  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) {
      return;
    }
    const onScroll = () => {
      offset.current = element.scrollTop;
    };
    element.addEventListener("scroll", onScroll);
    return () => element.removeEventListener("scroll", onScroll);
  }, [scroller]);
  // Keep the same rows in view, and `keep` if it was. Only once the content has
  // its new height, or the browser would limit the offset to the old one.
  const total = virtualizer.getTotalSize();
  const shownHeight = useRef(rowHeight);
  useLayoutEffect(() => {
    const before = shownHeight.current;
    if (before === rowHeight || total !== count * rowHeight) {
      return;
    }
    shownHeight.current = rowHeight;
    const element = scroller.current;
    if (!element) {
      return;
    }
    const viewport = element.clientHeight - header;
    let top = (offset.current / before) * rowHeight;
    // The header had the old row height too.
    const viewportBefore = element.clientHeight - (header > 0 ? before : 0);
    if (keep !== undefined && isInView(keep * before, before, offset.current, viewportBefore)) {
      top = scrollToSpan(keep * rowHeight, rowHeight, top, viewport);
    }
    element.scrollTop = top;
    offset.current = element.scrollTop;
  }, [rowHeight, total, count, scroller, header, keep]);
  return virtualizer;
}

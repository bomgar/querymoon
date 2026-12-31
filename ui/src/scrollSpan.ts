/** The scroll position that shows the span `[left, left + width)`, on either axis. */
export function scrollToSpan(
  left: number,
  width: number,
  scrollLeft: number,
  viewport: number,
): number {
  if (left < scrollLeft) {
    return left;
  }
  if (left + width > scrollLeft + viewport) {
    return Math.max(0, left + width - viewport);
  }
  return scrollLeft;
}

/** Whether the whole span is visible. */
export function isInView(
  left: number,
  width: number,
  scrollLeft: number,
  viewport: number,
): boolean {
  return left >= scrollLeft && left + width <= scrollLeft + viewport;
}

/** The start of the item at `index` among items of these sizes. */
export function startOf(sizes: number[], index: number): number {
  return sizes.slice(0, index).reduce((sum, size) => sum + size, 0);
}

/** The scroll position that shows the same part of the same item after a change of sizes. */
export function keepPosition(before: number[], after: number[], position: number): number {
  let start = 0;
  for (const [i, size] of before.entries()) {
    if (position < start + size) {
      return startOf(after, i) + ((position - start) / size) * (after[i] ?? 0);
    }
    start += size;
  }
  return startOf(after, after.length);
}

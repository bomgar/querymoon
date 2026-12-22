/** A vertical extent in viewport coordinates. */
export type Span = { top: number; bottom: number };

/**
 * How far to scroll (positive: down) to show an expanded node's subtree in
 * `view`: as much of it as fits, the node itself always visible (it ends up at
 * the top when the subtree is taller than the view). 0 when it is already shown.
 */
export function subtreeScroll(view: Span, subtree: Span): number {
  let delta = Math.max(0, subtree.bottom - view.bottom);
  // Never scroll the node itself out at the top (or leave it there).
  delta = Math.min(delta, subtree.top - view.top);
  return delta;
}

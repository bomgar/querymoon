# 0041. TanStack Virtual for the connection tree and result grid

- Status: Accepted
- Date: 2026-12-22

## Context

Expanding Tables used to mount a DOM node for every table. The result grid
already rendered a window of fixed-height rows with its own range and scroll
calculations. Both views need to navigate to rows outside that window.

## Decision

Use `@tanstack/react-virtual` for vertical scrolling in both views. The shared
`useVirtualRows` hook handles viewport measurement, overscan and keeping one
extra row mounted. The tree keeps the active descendant available to assistive
technology. The grid keeps a focused inline editor alive across scrolling.

Sharing the grid's previous calculations would also require maintaining resize
handling, non-contiguous ranges and sticky header offsets. A full tree component
would duplicate our lazy loading, keyboard navigation and search. TanStack
Virtual lets us keep these behaviors and the existing themed markup.

## Consequences

The frontend gains an MIT-licensed dependency and its virtual core. Both views
use fixed 22 px rows. Long tree errors are truncated with the full message on
hover. Loading and error rows take space without becoming navigation targets.
The tree still loads a whole group at once. Result paging and horizontal
scrolling are unchanged.

2026-12-23: The result grid pins row numbers and their header with CSS sticky
positioning. The existing column-width state drives both the header and rows.

2026-12-31: Rows are no longer always 22 px (#280). Tree rows share one height that
follows `font_size` in `[ui]`. Result rows share one that fits the larger of that and
the editor's font. Both are whole pixels. Code computes them once and hands them to
the virtualizer and, as `--row-height` and `--grid-row-height`, to CSS.

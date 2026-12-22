# 0043. Radix Menu for tree and grid context menus

- Status: Accepted
- Date: 2026-12-22

## Context

The tree opens a menu at the pointer or the active row. The grid targets the
clicked cell. Both views virtualize rows. A submenu can grow after opening as
SQL filenames arrive. Fixed coordinates could leave actions outside the window.

## Decision

Use `@radix-ui/react-menu`, the primitive behind Radix Context Menu. Its controlled
root and virtual anchor accept the coordinates both views already supply. The
higher-level context menu manages opening through its own trigger, which would
require forwarding keyboard openings as synthetic context menu events.

Portal both levels to the document body. Radix handles collision detection,
typeahead and arrow keys. CSS limits the menus to the available space and
allows scrolling. Keep the menu non-modal so the editor can receive the
dismissing click and scroll locking needs no injected styles (ADR 0025).

## Consequences

The frontend gains an MIT-licensed dependency and its positioning library,
Floating UI. Each view mounts one menu only while open. The app still handles
the editor's cancelled pointer events, focus restoration when launching dialogs
(ADR 0042) and focus transfer when asynchronous items arrive.

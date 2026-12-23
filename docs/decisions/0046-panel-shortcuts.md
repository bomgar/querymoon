# 0046. Local shortcuts and help in the tree and results

- Status: Accepted
- Date: 2026-12-23

## Context

The grid and execution plan already use Vim movement keys. In the connection
tree, the same letters could start or extend a name prefix. Giving commands
priority would interrupt prefixes containing command letters.

## Decision

Use the existing tree search for names and remove tree type-ahead. Keep
`/` and Ctrl+F local to the tree. Share movement, activation, copy and help
keys across views. Show the focused view's shortcuts with `?` and provide a
button in each header. Where right-click offers a menu, open the same menu
with `m`, Shift+F10 or the Menu key.

## Consequences

Finding a name requires focusing search first. Commands work immediately
regardless of typing speed. Search and cell inputs keep normal text entry.
Keyboard menus use the current item or cell and preserve grid selections.

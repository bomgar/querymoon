# 0050. Keyboard focus across application panes

- Status: Accepted
- Date: 2026-12-24

## Context

Neovim knows its splits but cannot move focus into the connection tree or
results. Users may already have mappings for navigating splits.

## Decision

Handle H/J/K/L for directions and P for previous pane in the frontend.
Use Alt on Linux and Ctrl+Cmd on macOS to preserve Option character input
and Cmd+H for Hide. Treat Neovim as one pane and leave Ctrl+W to Neovim.
Moving right from the tree restores the most recently focused right-hand
pane, initially the editor.

## Consequences

The application consumes these shortcuts even at pane edges. Users can
remap or disable individual bindings under `[panes]` to avoid conflicts.
A user's binding wins over a default with the same keys, which is disabled,
so a config shared between platforms stays valid.
Returning focus to the existing control preserves the active split and
selections without sending commands to Neovim.

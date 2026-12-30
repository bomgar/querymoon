# 0053. Spacing tokens of our own

- Status: Accepted
- Date: 2026-12-29

## Context

Each component chose its own paddings and gaps, mostly 2 to 8 px. Pane edges
did not line up, related and unrelated controls were spaced alike, and rules
between stacked strips had to do the grouping.

## Decision

Define spacing as CSS custom properties in `ui/src/styles.css`, without a
library or build step. The scale has the nine steps of Radix Themes (4 to
64 px). Role tokens on top of it name recurring relationships, such as
`--pane-inset` and `--gap-group`. Component styles use the roles first.

Heights shared by headings, toolbars and controls are separate size variables,
since they follow the text size (#280) while spacing stays fixed. Neovim's
colorscheme and `[theme]` set neither.

## Consequences

One token moves all pane edges together. Stylelint-like enforcement
is left out, so reviews check for literal spacing. Chrome takes slightly more
room: at 1280 × 800 one editor line and one result row.

Spacing alone did not carry the grouping. Pane headings keep a shade and a rule
of their own to stand apart from the toolbar below, thin dividers separate the
groups inside a toolbar, and controls that act as one are joined.

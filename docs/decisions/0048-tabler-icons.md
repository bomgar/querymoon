# 0048. Tabler icons for the app UI

- Status: Accepted
- Date: 2026-12-25

## Context

The tree maintained its own SVG paths and the app used font-dependent
characters for disclosure, sorting and closing. We want consistent icons
that also cover database objects such as materialized views.

## Decision

Use named imports from `@tabler/icons-react` (MIT) for app icons. Tabler
provides both a framed eye (materialized views, next to the plain eye of
views) and a highlighted column, so we can cover the full tree without maintaining custom paths. Use its default outline
stroke at 14 px for objects and 12 px for controls, inheriting theme colors.
Keep Neovim glyphs under the editor's font and highlight handling.

## Consequences

The production JavaScript bundle grew from 171.99 to 173.47 kB gzipped
in the initial Vite build. Only the imported icons ship. Tree objects keep
their semantic names independently of the library's component names.

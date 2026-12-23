# 0045. CSS Modules for component styles

- Status: Accepted
- Date: 2026-12-23

## Context

The frontend kept layout, editor, tree, dialog and result styles in one file.
Prefixes kept selectors distinct, but changing a component required checking
global names and their uses in other components, event handlers and tests.

## Decision

Use Vite's CSS Modules for component and feature styles. Keep each
`*.module.css` beside its owner. Related components can import the same module
when they share layout or presentation, as the results toolbar and plan do.

Load fonts and global styles before the app. Keep theme defaults, base rules
and shared control conventions in global CSS. Neovim still updates custom
properties on the document root (ADR 0016), including for portaled UI.

Use existing ARIA attributes for styling when they express the state exactly.
Use data attributes for other states such as edited cells. Import module names
where a test or DOM lookup specifically needs a class.

## Consequences

Local names can repeat across components. Vite handles scoping without a new
dependency or a separate build step. Its default TypeScript declarations do
not check that a class exists. Vitest processes the modules so tests exercise
the real class exports and selectors.

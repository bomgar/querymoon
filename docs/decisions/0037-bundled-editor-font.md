# 0037. Bundled JetBrains Mono; the result grid uses the editor's font

- Status: Accepted
- Date: 2026-12-22

## Context

Without `guifont` the editor tried `JetBrains Mono`, `DejaVu Sans Mono` and `Menlo`,
whichever was installed, then the generic monospace font. Most Neovim users run
Neovim in a terminal and never set `guifont`, so the editor's look depended on
what the system happened to have. The result grid, row detail and result errors
used `ui-monospace, monospace`, which can be a different font from the editor's
(decision record 0016: no font changes outside the editor). Issue #207.

## Decision

- **JetBrains Mono 2.304 is bundled** (SIL OFL 1.1, no Reserved Font Name):
  regular, bold, italic and bold italic as woff2 from the official release, vendored in
  `ui/src/assets/fonts/jetbrains-mono/` with its `OFL.txt` and loaded with
  `@font-face` (`ui/src/fonts.css`; the CSP already allows the app's own fonts).
  About 380 KB.
- **Font order:** without `guifont`, the bundled JetBrains Mono, then icon
  fallbacks, then `ui-monospace, monospace`. With `guifont`, its families, then
  icon fallbacks, then the bundled JetBrains Mono, then the generic families. The
  old named defaults (`DejaVu Sans Mono`, `Menlo`) are gone: the bundled font
  is always there.
  2026-12-31 (#284): Neovim 0.13 has a built-in `guifont` list, which looked like
  the user's choice. The app clears the option before the user's config runs.
  Rejected: comparing values (overrides a user who sets the same list) and
  `was_set` (not in the UI event, needs an extra query).
- The face is named `JetBrains Mono`, so it also answers a `guifont` naming
  JetBrains Mono (an installed copy is shadowed by the same font).
- A canvas does not load web fonts by itself: the editor loads the four faces
  (`document.fonts.load`), then measures the cell again and redraws.
- **One monospace font in the app:** the editor writes its font list to the CSS
  variable `--font-mono` (live, as `guifont` or icon fallbacks change); the result
  grid, row detail and result errors use it. Only the family is shared: the grid
  keeps its own 12px size, since a `guifont` size meant for code is usually too
  large for a dense table. Supersedes the font part of 0016 for monospace text;
  panels keep the system UI font. 2026-12-31 (#280): the grid no longer has its
  own size. Next to the editor two sizes of one font looked wrong, so cells, row
  details, messages and plans take the size from `guifont` too.
  Without a size in `guifont` the editor uses 12 points, before 14 px.
- **Notices:** the font is vendored, not a package, so the license allowlist check
  does not see it; `just notices` appends its `OFL.txt` to the third-party
  notices. Rejected: `@fontsource/jetbrains-mono` (an npm dependency only for
  files, and OFL-1.1 on the allowlist).

## Consequences

- The editor looks the same on every machine without `guifont`; the result grid
  matches the editor.
- Updating the font means replacing the woff2 files and the version in the
  `justfile`'s notices.
- Not bundled: a Nerd Font symbols font, or a UI (sans-serif) font.

# 0054. A settings dialog that edits config.toml

- Status: Accepted
- Date: 2026-12-31

## Context

[0005](0005-config-and-working-directory.md) left `config.toml` to the user, so
changing a text size meant finding the file and the name of the key. People also
keep this file in dotfiles repositories, with comments and their own order.

## Decision

- A dialog edits common settings in `config.toml`. The file stays the only place for
  them. A second file for values from the dialog was rejected, since two places
  would have to be compared to know which value applies.
- **Only changed keys are written.** Other settings always keep their values. In
  `[section]` tables, the notation of our documentation, comments, order and
  formatting stay too. Inline tables and dotted keys are left to `toml_edit`: their
  layout may shift, and a comment next to a removed key can be lost. Editing the
  text ourselves in every notation was rejected, since handling commas, comments
  and braces is what `toml_edit` is there for.
- Reset removes the key, and the setting follows the default again, also when a
  later version changes it.
- The dialog reads the file each time it opens. Saving sends back the text it was
  given and is refused if the file is different by then. Merging was rejected as
  too complex for a file that is rarely edited in two places at once.
- An invalid file is not edited. The dialog opens it in Neovim instead.
- Writing is atomic and follows symlinks, so a link into a dotfiles repository
  stays a link. A read-only file is an error, although a rename could replace it.
- The dialog accepts `page_size` only up to the limit the drivers clamp it to. The
  parser stays lenient, because one invalid value makes the app ignore the file.
- The copy format and header row are left to the results toolbar, whose remembered
  choices win over `config.toml`.
- A button at the right end of the editor header, the window's top right corner, and
  `:QuerymoonSettings` open it. An icon in the status bar was too easy to miss, and a
  menu bar would take a row of height for few entries. There is no default shortcut,
  which would take a key away from Neovim.

## Consequences

- Changes still apply after a restart, as the config is read once at startup.
- A new setting needs an entry in `crates/app/src/settings.rs` and a label in the
  dialog to appear there. Key mappings, pane shortcuts, theme colors and paths are
  still edited by hand.

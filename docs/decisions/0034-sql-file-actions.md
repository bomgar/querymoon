# 0034. Renaming, duplicating and deleting SQL files from the tree

- Status: Accepted
- Date: 2026-12-20

## Context

SQL files could be created and opened from the tree, but not renamed,
duplicated or deleted (#163). A file may be open in Neovim, possibly with
unsaved changes, and the language server tracks it by URI: its connection,
diagnostics and run state.

## Decision

- **Context menu** on a SQL file: Rename…, Duplicate…, Delete…. Rename and
  Duplicate ask for the name in a dialog (like New SQL file…), prefilled with the
  name or `<name>-copy.sql`. Rejected for now: inline editing of the tree label.
- **Names** are validated like new files (`.sql` added, no separators, not
  hidden). Files stay in their connection's `sql/`, and an existing file is never
  replaced. A case-only rename of the same file is allowed, and renaming to the
  unchanged name does nothing. Files are named by connection id and file name,
  not by path. An existing file only needs to be a name as the tree lists it, so
  every listed file can be renamed or deleted. Moving a file to another connection
  is out of scope (#14). 2026-12-22: cut and paste in the tree moves files between
  connections (0039).
- **The app changes the disk, Neovim follows.** After a rename, the plugin
  renames the buffer (`:file`, then re-reads it, because `:file` marks the buffer
  as not edited and `:write` would refuse with E13). Unsaved changes are put back
  and stay unsaved. Neovim's LSP client keeps the URI it attached with, so the
  querymoon client is detached before and attached again after: the server sees
  the old document close and the new one open. The old name's leftover
  alternate buffer is removed. An unloaded buffer is loaded for the rename and
  unloaded again (renaming it alone would leave the same E13 for later).
- **Duplicate** copies the file on disk, not the buffer's unsaved changes, and
  opens the copy.
- **Delete is permanent** (no OS trash: no extra dependency, and the working
  directory may be under version control). The confirmation says it can't be
  undone and warns when the file has unsaved changes in Neovim. Delete is
  enabled only once Neovim has answered (or after 3 seconds, with a note that it
  did not). The buffer is
  wiped. Its windows show their alternate buffer or an empty one, and the
  welcome page replaces an empty current buffer.
- The Neovim side runs scheduled (like opening a file), so a prompt does not
  block the request. Its errors are shown in Neovim, and the disk change stands.

## Consequences

- Undo history of a renamed buffer depends on `undoreload`. A modified buffer is
  re-read before its lines are put back.
- A buffer already named like the target (a file deleted outside the app but
  still open) makes the rename of the buffer fail with an error in Neovim. The
  file itself is renamed.

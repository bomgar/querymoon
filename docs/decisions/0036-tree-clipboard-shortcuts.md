# 0036. OS shortcuts in the tree: SQL files on the system clipboard

- Status: Accepted
- Date: 2026-12-22

## Context

SQL files could be renamed, duplicated and deleted only from the tree's context
menu (0034), and there was no way to copy or move a file to another connection
or to copy a database object's name. Users expect the usual OS shortcuts in a
tree of files (#198).

## Decision

- **Shortcuts** (the tree has focus; Ctrl on Linux, Cmd on macOS): C copies, X
  cuts, V pastes; F2 renames; Delete (also Cmd+Backspace on macOS) deletes. Rename
  and delete open the existing dialogs. The context menu shows each shortcut next
  to its entry. Editor and result grid shortcuts are unchanged.
- **Files go on the system clipboard as files** (arboard's file list:
  `text/uri-list` on Linux, file URLs on macOS), not on an app-internal clipboard,
  so files can be pasted into and from a file manager. arboard was already a
  dependency. Rejected: an internal clipboard (simpler, but no file manager).
- **Paste** on a connection, its SQL folder or a SQL file in it copies the
  clipboard's `.sql` files into that connection's `sql/`, also from another
  connection or from outside the working directory. Other files are skipped and
  named in a message. The backend first returns a plan (which names are free),
  then pastes file by file.
- **Name clash:** a file is never replaced. For a taken name, the file-name dialog
  asks for another name, prefilled with a free `<stem>-copy.sql` (`-copy-2`, …).
  Cancel skips that file. Rejected: automatic suffixes, which hide that the name
  was taken.
- **Cut** is remembered by the app, since the clipboard has no portable "cut". The
  file counts as cut while the clipboard still holds it (copying anything else ends
  it). The backend decides whether a paste moves, when it pastes, not from what
  the frontend sends. arboard puts a symlink on the clipboard resolved, so the
  app maps the resolved path back to the file it put there (a symlinked file
  keeps its name and stays cut). Pasting a cut file moves it (rename, or copy and delete across file
  systems). Its buffer follows like a rename (0034), and its connection changes
  with its directory. Pasting it into its own connection does nothing. After the
  move the clipboard is cleared if it still names the old place.
- **One paste, distinct names:** a name taken by an earlier file of the same
  paste counts as taken, and each taken file gets its own suggestion.
- **Copy name** (Ctrl/Cmd+C or the context menu on a database, schema, table,
  view, column, index or constraint) copies the bare name. It is quoted when the
  connection's dialect needs it, by the same rules as completion.

## Consequences

- Moving files between connections is possible (0034 left it out of scope). Files
  outside the working directory that should belong to a connection are still #14.
- On Linux the app serves what it put on the clipboard, so a copied file is
  available while the app runs (or longer, with a clipboard manager).
- A file manager that marks a cut with its own format (`x-special/gnome-copied-files`)
  is not read: files cut there are copied, not moved.

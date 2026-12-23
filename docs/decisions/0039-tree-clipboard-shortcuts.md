# 0039. OS shortcuts in the tree: SQL files on the system clipboard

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
- **Files go on the system clipboard as files**, not on an app-internal
  clipboard, so files can be pasted into and from a file manager. Rejected: an
  internal clipboard (simpler, but no file manager).
  - On Linux the app offers them through GTK (the `gtk` crate, already in the
    build through Tauri; X11 and Wayland alike) in three formats: GNOME's
    `x-special/gnome-copied-files` (what Thunar, Nautilus, Caja, Nemo and PCManFM
    paste; Thunar pastes nothing else), `text/uri-list` (Dolphin and others) and
    the paths as text. arboard offers only `text/uri-list`, which Thunar does not
    paste. GTK serves the clipboard from the main thread, which owns it while the
    app runs.
  - On macOS AppKit writes a file URL for Finder.
  - Reading uses arboard's file list (`text/uri-list`), which file managers offer
    too.
  - File managers are always offered a **copy**, also for a file cut in the tree:
    a file manager moving it out of the working directory would leave its open
    buffer behind.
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
  the frontend sends. On macOS the clipboard gives a path back changed: symlinks
  resolved and accented letters decomposed (`Ü` as `U` and a combining
  mark). So the app reads the path back after writing it and maps that spelling
  to the file it put there (which keeps its name and stays cut). Pasting a cut file moves it (rename, or copy and delete across file
  systems). Its buffer follows like a rename (0034), and its connection changes
  with its directory. Pasting it into its own connection does nothing. After the
  move the clipboard is cleared if Querymoon still owns it and it names the
  old place.
  - 2026-12-23 (#222) A move requires the original GTK offer to be live and
    its URI list to have been served, or the macOS pasteboard change count
    to match the count returned by `clearContents` when claiming the
    pasteboard. We use the same `objc2` crates as arboard to publish the URL
    because arboard does not return this count. A later copy of the same path counts as a copy. Moves use
    an exclusive rename so another writer cannot lose its file.
- **One paste, distinct names:** a name taken by an earlier file of the same
  paste counts as taken, and each taken file gets its own suggestion.
- **Copy name** (Ctrl/Cmd+C or the context menu on a database, schema, table,
  view, function, procedure, sequence, column, index, constraint or trigger)
  copies the bare name. It is quoted when the
  connection's dialect needs it, by the same rules as completion.

## Consequences

- Moving files between connections is possible (0034 left it out of scope). Files
  outside the working directory that should belong to a connection are still #14.
- On Linux the app serves what it put on the clipboard, so a copied file is
  available while the app runs (or longer, with a clipboard manager). Wayland
  lets only a focused window set the clipboard, which the tree's window is when
  a shortcut or menu entry is used.
- A file manager that marks a cut with its own format (`x-special/gnome-copied-files`)
  is not read: files cut there are copied, not moved.

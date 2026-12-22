# 0036. The tree's expanded and selected nodes, remembered per working directory

- Status: Accepted
- Date: 2026-12-22

## Context

After a restart the connection tree was fully collapsed: users had to expand the
connection, database, schema and Tables again each time (#164). Expanding a
connection connects it, possibly with a password prompt.

## Decision

- The keys of the expanded nodes and of the selected node are remembered **per
  working directory** in `<working-dir>/.querymoon/tree.json`. The folder holds a
  `.gitignore` of `*` (written by the app if missing), so this state stays out of
  version control even when the working directory is under it.
- **JSON, not TOML**: the file is app state that nobody edits by hand.
  `state.toml` (decision 0005) was rejected because the tree is per working
  directory, not app-wide.
- Saved shortly after a change (debounced) and when the tree goes away; unchanged
  state is not written. A missing or broken file means nothing is restored.
- **Startup never connects.** What was expanded under a connection is restored
  once the tree sees it connected (e.g. the user expands it); the remembered
  selection is then selected and scrolled into view, unless something else was
  selected meanwhile. The scroll offset is not stored.
- Keys of nodes that no longer exist are forgotten: those of deleted connections,
  and those under a loaded node that has no matching child any more.

## Consequences

- The working directory gets a `.querymoon/` folder once the tree changes.
- Pane sizes (#32) may live in the same folder later, if they should be per
  working directory.

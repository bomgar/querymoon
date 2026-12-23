# 0019. Copy and export: one writer, streamed export by re-running

- Status: Accepted
- Date: 2026-12-16

## Context

Getting data out of the result panel is one of the most frequent actions; results
can be larger than what is loaded.

## Decision

- **Formats: TSV (default), CSV, JSON Lines**, behind one Rust writer used for copy
  and export. CSV per RFC 4180 with CRLF; TSV quotes only for tabs, line breaks or
  a leading quote (as spreadsheets read it); JSON Lines = one compact object per
  row keyed by column name (repeated names get a suffix), numbers/booleans/JSON as
  JSON values, NULL as `null`, no header.
- NULL: empty field in CSV/TSV, `null` in JSON, `NULL` for a single copied cell.
- **Rows and columns copy in the chosen format; a single cell copies its raw
  value.** Header row optional.
- Copy format and header are remembered app-wide (`state.toml`), defaults from
  `config.toml` `[results]`.
- **Export re-runs the statement on its own session and streams pages** into
  a temporary file, renamed when complete (failures and cancel leave nothing).
  Progress and Cancel in the toolbar.
- **Clipboard and save dialog run in the backend** (Tauri plugins): the frontend
  never names a file to write and needs no plugin permissions.

## Consequences

- Exporting runs the query a second time.

2026-12-17 (#39): **export writes values in full.** Cutting long values (10 000
characters, 5 000 bytes) is an option of execution (`CellValues::Clipped` for the
grid, `CellValues::Full` for export; fetched pages follow the choice made at
execution). **Copy works on the rows the panel holds, which are the grid's clipped
values**: a value longer than 10 000 characters is copied with its `…` cut. Use
export for such values.

2026-12-17 (#45, #40, #41): **export refers to a backend-held statement** (run id
and index), **only re-runs read-only statements** (others: buttons disabled, copy
the loaded rows), runs on a read-only session, and **applies the current sort**
(ADR 0025).

2026-12-20 (#173): **pasting into the editor reads the clipboard with `arboard`
directly** (already used by the clipboard plugin; MIT/Apache-2.0), because the
plugin cannot read the Linux primary selection (middle-click paste). Its
`wayland-data-control` feature is on: without it the primary selection is read
through XWayland, which is stale while a Wayland window has focus; compositors
without the protocol fall back to X11. Writing (copying rows) stays with the plugin.

2026-12-22 (#214): **each export owns a unique temporary file** in the
destination directory (`tempfile::NamedTempFile`). The fixed `<file>.partial`
path could belong to another export or an unrelated file. Only a successful
export replaces the destination. If several exports target the same path,
the last successful rename wins. Tree state saves (ADR 0036) use the same
approach. Both keep the temporary file’s default owner-only permissions
when published, including when replacing an existing file.

2026-12-23 (#226): Rectangular ranges use the same format and header
settings as whole rows and columns. Copy follows display order, including for
a single row or column of a range. A lone cell still copies its plain value.

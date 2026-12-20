# 0001. Tauri with a Rust core and a React frontend

- Status: Accepted
- Date: 2026-12-16

## Context

A desktop database client for macOS and Linux needs native performance for the
editor bridge and database drivers, and a flexible UI for trees, tables and
dialogs.

## Decision

- Shell: **Tauri v2** (Rust backend, system webview).
- Core language: **Rust**, as a Cargo workspace; crates are added when needed
  (`app`, `nvim`, `lsp`, `db`).
- Frontend: **React + TypeScript** (strict), Vite, **pnpm**; lint/format with
  **Biome**; Rust with rustfmt and clippy (`-D warnings`).
- Task runner: **`just`** as the single entry point (`just check` runs what CI runs).
- `rust-version` tracks current stable (an app has no reason to support old
  compilers; an old MSRV held dependencies back). Node is pinned via
  `.node-version` (24), pnpm via `packageManager`.
  2026-12-20: Node 24 is the only supported version (frontend test dependencies
  fail on older Node 22 releases; #178).
- Logging with `tracing`, filter from `QUERYMOON_LOG`; invalid values fall back
  to `info` with a warning.
- `ui/src/backend.ts` is the only place that calls Tauri commands; Tauri commands
  are thin wrappers around tested logic.

## Consequences

- On Linux the app depends on WebKitGTK 4.1; webview quirks (e.g. needing
  `-webkit-user-select`) have to be handled.
- Small binaries; no bundled browser engine.

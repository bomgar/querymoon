# 0021. Tests with a 70% coverage gate, against real engines

- Status: Accepted
- Date: 2026-12-16

## Context

The project is built iteratively and largely by an AI assistant; regressions must be
caught automatically.

## Decision

- **Tests are part of every change.** Line coverage **≥ 70%** for Rust
  (cargo-llvm-cov) and the frontend (Vitest), gated separately in CI. Exclusions
  are listed with a reason (`justfile`, `vite.config.ts`).
- Logic stays out of thin glue (Tauri commands, React components, I/O).
- **Real engines:** SQLite in-process, PostgreSQL via `QUERYMOON_TEST_POSTGRES_URL`
  (a service in CI). **Real Neovim** (headless, isolated `XDG_*`) for editor and
  plugin tests, including end-to-end tests with the language server.
- **CI (GitHub Actions):** Linux runs `just check` (format, lint, tests, coverage)
  with a PostgreSQL service and reports coverage in the job summary; macOS runs
  `just lint test`; both build.

## Consequences

- Contributors need Neovim 0.13+ and optionally a PostgreSQL container locally.
- 2026-12-25 (#250). `just lint`, and so CI on both platforms, also runs
  `just contracts`: crate dependencies, the production CSP, CSS Modules, decision
  records, links in the guides and the offline help index. Rules a check can
  enforce live there or in lints instead of in `AGENTS.md`.

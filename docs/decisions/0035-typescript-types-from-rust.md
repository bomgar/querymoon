# 0035. TypeScript types generated from the Rust types (ts-rs, not committed)

- Status: Accepted
- Date: 2026-12-21

## Context

The frontend talks to the backend through Tauri commands, channels and events
(`ui/src/backend.ts`). The types they carry were mirrored in TypeScript by hand
(48 "Mirrors …" types). Nothing checked the copies: a renamed field, a new enum
variant or a changed `serde` attribute only showed up at runtime as `undefined`
fields or unhandled variants. One copy had already drifted (PostgreSQL's
`defaultSchema` was missing). Issue #185.

## Decision

- **ts-rs** (MIT) generates the TypeScript types from the Rust types:
  `#[derive(TS)]` next to `Serialize` / `Deserialize` on every type the
  frontend exchanges with the backend. ts-rs reads the `serde` attributes, so the
  generated types follow the wire format.
- **Types only.** The hand-written `invoke` / `listen` wrappers in `backend.ts`
  stay. It imports the generated types and re-exports them under the names the
  frontend uses (e.g. `Frame` as `GridFrame`). tauri-specta (which also generates
  command and event bindings) was rejected for now: its Tauri 2 version is still
  a release candidate (`2.0.0-rc.*`).
- **Optional `ts` cargo feature.** The derives are
  `#[cfg_attr(feature = "ts", derive(ts_rs::TS))]` in `querymoon-db`,
  `querymoon-nvim` and the app crate. The app's `ts` feature enables them, so
  normal and release builds do not compile ts-rs. Clippy, tests and coverage run
  with `--all-features`, so the derives and the generator are checked.
- **One generated file, not committed:** `ui/src/generated/bindings.ts`
  (gitignored), written by the app's `bindings` example
  (`crates/app/src/bindings.rs`). The example starts from a list of root types
  and also collects the types they use. It writes them sorted by name, with the
  Rust doc comments. It is a cargo example rather than a bin, because the Tauri
  bundles would ship every bin.
- **Generation runs before every type check.** `pnpm bindings` (`just bindings`)
  generates the file, and `pnpm typecheck` / `pnpm build` (and so `just lint`,
  `just build`, the bundles and CI) run it first. `just dev` runs it so the
  editor sees the types. Vitest and Vite do not need the file: they strip
  type-only imports.
- **64-bit integers are `number`**, as JSON delivers them (ids, counts and
  milliseconds stay far below 2^53), instead of ts-rs's default `bigint`.
- **Where ts-rs cannot know the wire format, a `#[ts(...)]` attribute says it:**
  `ts(optional)` for fields omitted when unset (`skip_serializing_if` without
  `default`), `ts(rename_all)` where serde uses `rename_all(serialize = …)`, and
  `ts(type = …)` for strings with a fixed set of values (`MouseInput`). Where
  such a set already exists as a generated type, the override refers to it rather
  than copying it: `ConnectionSummary.engine` is `Engine["engine"] | null`. A test
  fails on snake_case field names, so a missed rename shows up.
- The generated file is excluded from frontend coverage. It contains no code.

## Consequences

- A change to a type the backend exchanges is checked against the frontend by
  `tsc` (`just lint`, CI): drift fails the build instead of the running app.
- Type-checking the frontend needs a Rust build (the app crate with the `ts`
  feature), which is incremental after the first one. A fresh clone has no
  bindings until `just bindings`, `just lint` or `just dev` has run. Until then,
  the editor's TypeScript server shows missing imports.
- `pnpm build` keeps its type check (it had one before), and Tauri runs it as
  `beforeBuildCommand`. So `just build` and the release bundles also compile the
  app in the dev profile with the `ts` feature, and CI's build step repeats the
  check `just check` already ran. This cost is accepted: a build never ships a
  frontend that does not match the backend, whichever way it was started.
- A new type sent to or from the frontend needs the derive and, if no root uses
  it yet, an entry in the root list in `crates/app/src/bindings.rs`.
- 2026-12-25 (#250). The registration macro now also emits command names
  for the generated TypeScript union. Renaming a registered command breaks
  stale wrapper calls at type check time. Parameter keys remain hand-written.

# querymoon

A desktop database client (in the spirit of DBeaver / DataGrip) whose editor is an
**embedded Neovim**, and whose SQL intelligence is delivered through an **in-process
language server**. Runs on macOS and Linux.

## Product principles

- **Neovim is the editor, not a widget imitation.** We embed a real `nvim --embed`
  process and render its UI ourselves. The user's own config is loaded.
- **Everything SQL-related flows through LSP.** Executing a query is an LSP command /
  code action. Errors (syntax and database) are LSP diagnostics. Completion, hover,
  etc. are LSP features. The UI does not bypass the LSP for editor interactions.
- **Real UI where the editor is weak.** The connection tree and result tables are
  native app UI (virtualized tables, not text buffers).
- **One look.** The app theme is derived from the active Neovim colorscheme by default;
  users can override tokens in `config.toml` (`[theme]`).
- **Iterative.** Work proceeds in small, demonstrable steps that the user validates
  in the running app. Planned work and ideas are GitHub issues.

Product overview: `docs/product.md`. Architecture: `docs/architecture.md`. Why things
are the way they are: decision records in `docs/decisions/` (read the relevant ones
before changing an area).

## Decided architecture (high level)

| Area | Decision |
|---|---|
| Shell / UI | Tauri (Rust backend + React frontend in system webview) |
| Core language | Rust |
| Editor | System-installed `nvim --embed` (not bundled, minimum 0.13), msgpack-RPC UI protocol (`ext_linegrid`), grid drawn by our frontend |
| Neovim config | User's normal config; app sets `vim.g.querymoon = true` (analogous to `vim.g.vscode`) before user config runs, and injects a small app-side Lua plugin that attaches the LSP |
| App config | `~/.config/querymoon/config.toml` (XDG, also on macOS), read at startup |
| Project data | Central working directory (config `working_dir`, default `~/.local/share/querymoon`): connections as TOML, one subdirectory per connection, each with a `sql/` folder of SQL files bound to it |
| Testing | Measured coverage, **≥ 70%** for Rust and frontend, enforced in CI |
| Language server | App-only, runs inside the app process; Neovim's built-in LSP client connects to it over a local channel |
| Databases | PostgreSQL, MySQL / MariaDB, SQLite, behind a driver abstraction |
| Theming | Theme tokens derived from Neovim highlight groups, overridable by a user theme file |
| Targets | macOS, Linux (Windows not a goal) |

Process / data flow sketch:

```
 ┌──────────── Tauri app (Rust) ──────────────┐        ┌─ Webview (frontend) ─┐
 │  nvim UI bridge  ◄── msgpack-RPC ──► nvim  │◄──────►│ editor grid (canvas) │
 │  SQL language server ◄── LSP ──────► nvim  │ events │ connection tree      │
 │  DB driver layer (pg, sqlite, ...)         │◄──────►│ result tables        │
 │  connection/config store, theme service    │        │ theme (CSS vars)     │
 └────────────────────────────────────────────┘        └──────────────────────┘
```

The LSP, the DB layer and the UI bridge share state in-process (e.g. "which connection
is this buffer bound to", "deliver this result set to the result panel").

## Config and working directory

Paths follow XDG on Linux **and** macOS (`XDG_CONFIG_HOME` / `XDG_DATA_HOME` respected):

- Config: `~/.config/querymoon/config.toml`, read once at startup (restart to apply
  changes). Missing file → defaults; invalid file → defaults + problem shown in UI.
- Working directory: `working_dir` in the config, default `~/.local/share/querymoon`.
  `QUERYMOON_WORKING_DIR` overrides it for one run (use it in development and tests so the
  real one stays untouched).

The working directory holds all connections and their SQL files, so it can be put
under version control:

```
<working-dir>/
└── connections/
    ├── local-postgres/
    │   ├── connection.toml     # engine, host, db, user, options; never secrets
    │   └── sql/
    │       ├── reports.sql     # SQL files bound to local-postgres
    │       └── scratch.sql
    └── app-sqlite/
        ├── connection.toml
        └── sql/
```

The app also keeps the tree's expanded/selected nodes in `<working-dir>/.querymoon/`
(ignored by git via its own `.gitignore`).

- A SQL file's connection is determined by where it lives: `<connection>/sql/`.
- Passwords and other secrets are never written to TOML (OS keychain or env var
  references).
- Connection TOML schema: see `docs/decisions/0006-connections-as-files.md`.

## Repository layout

```
Cargo.toml          # Rust workspace (members: crates/*); shared lints
crates/app/         # Tauri app crate (binary `querymoon`, lib `querymoon_lib`)
  src/lib.rs        # startup glue only; commands.rs = Tauri commands (thin wrappers)
  src/bindings.rs   # TypeScript bindings (feature `ts`): types the frontend exchanges;
                    #   examples/bindings.rs writes them (`just bindings`)
  src/{paths,config,workspace,logging}.rs  # tested logic
  src/editor.rs     # embedded Neovim lifecycle (start/restart/exit), EditorStatus, input
  src/clipboard.rs  # reads the clipboard / primary selection for terminal-style paste;
                    #   FileClipboard: SQL files copied/cut in the tree, as files on the clipboard
                    #   (written with GTK on Linux, in the formats file managers paste)
  src/fonts.rs      # detects installed Nerd Fonts as icon fallbacks
  src/connections.rs # connection manager: tree children, sessions, save/delete/test
  src/passwords.rs  # password prompts: requests to the frontend, answers kept in memory
  src/watcher.rs    # debounced watcher: working dir, filtered to connections/
  src/execution.rs  # runs SQL for the language server (one run per connection), paging,
                    #   cancel; QueryEvents for the result panel; execution/transactions.rs:
                    #   auto-commit, transaction state, commit/rollback (SessionState events);
                    #   execution/edits.rs: editability, edit preview, applying edited cells
  src/editing.rs    # editing result cells: editable or why not, UPDATEs from edited values
  src/runtime_dir.rs # private per-process dir: LSP socket + Lua runtime (stale ones cleaned)
  src/files.rs      # validation of files the frontend opens or creates
  src/sql_files.rs  # rename, duplicate, delete SQL files in a connection's sql/ (buffers follow);
                    #   paste plan + paste (copy, or move a cut file) from the clipboard
  src/theme.rs      # theme tokens from Neovim highlight groups + [theme] overrides
  src/export.rs     # export to a file: re-run on a separate session, stream pages
  src/result_settings.rs # copy format/header: [results] defaults + state.toml
  src/tree_state.rs # tree's expanded/selected nodes: <working-dir>/.querymoon/tree.json
  src/ddl.rs        # DDL of tree objects: show in Neovim, copy, new SQL file, append (buffer or file)
crates/db/          # querymoon-db: connection.toml schema, working-dir store, keychain secrets,
                    #   drivers (PostgreSQL via tokio-postgres, MySQL/MariaDB via mysql_async,
                    #   SQLite via rusqlite),
                    #   statement splitter (split.rs), paged execution on a separate connection,
                    #   schema catalog (driver/catalog.rs), DDL of objects (driver/ddl.rs,
                    #   {pg,my,sqlite}_ddl.rs), CSV/TSV/JSON Lines writers (export.rs)
crates/lsp/         # querymoon-lsp: in-process language server (tower-lsp-server), document store,
                    #   connection binding from file location, Unix socket listener,
                    #   querymoon.run/querymoon.cancel commands, code actions (execute.rs), live checks
                    #   + run failures merged per document (diagnostics.rs); SQL analysis behind
                    #   the `SqlAnalysis` trait (analysis/, tolerant token-based impl), completion/
                    #   hover/definition from analysis + catalog (intelligence.rs),
                    #   reserved words per dialect for quoting (reserved.rs),
                    #   whitespace-only formatting (format/),
                    #   per-statement run state for the sign column (run_state.rs);
                    #   the app implements its `Executor` trait
crates/nvim/        # querymoon-nvim: find/version-check/spawn Neovim, UI session (nvim-rs)
  runtime/          # the embedded `querymoon` Lua plugin (lua/querymoon/init.lua, signs.lua,
                    #   save.lua, health.lua)
  tests/            # integration tests against a real headless nvim (needs 0.13+)
  tauri.conf.json   # Tauri config; frontend dist = ui/dist
  capabilities/     # Tauri permission sets
package.json        # frontend deps + scripts (pnpm); vite.config.ts, tsconfig.json at root
ui/                 # React + TypeScript frontend (Vite root)
  src/backend.ts    # the only place that calls Tauri commands (typed wrappers); its types
                    #   come from src/generated/bindings.ts (generated from Rust, gitignored)
  src/tree/         # connection tree (model, state hook, component, remembered state)
  src/connections/  # connections pane, dialog, form helpers
  src/results/      # result panel: reducer over query events, virtualized grid
  src/session/      # connection header above the editor, transaction guard (ask before
                    #   a session with an open transaction ends)
  src/theme/        # applies theme tokens as CSS variables (live)
  src/fonts.css     # bundled JetBrains Mono (woff2 + OFL.txt in src/assets/fonts/)
  src/test/         # test setup and fixtures
docs/product.md     # what querymoon is: principles, features, non-goals
docs/architecture.md # components, flows, paths, testing
docs/decisions/     # decision records (NNNN-*.md, index in README.md, template.md)
docs/releasing.md   # versioning and the release workflow
about.toml          # cargo-about: license allowlist (Rust + frontend), nvim-rs exception
assets/             # logo (large_logo.png; README shows logo.webp, 960 px) and icon artwork; app-icon.png =
                    #   icon.png cut out and padded, source of crates/app/icons
                    #   (`pnpm tauri icon assets/app-icon.png -o <tmp>`, copy the ones in tauri.conf.json)
packaging/          # Homebrew cask template (rendered on release);
                    #   licenses/ = notices template + frontend notices/check script
justfile            # single entry point for all tasks
```

New crates go under `crates/` when a feature needs them.

## License

Apache-2.0 (`LICENSE`), also set in `Cargo.toml` and `package.json`. New dependencies
must be compatible with it (no GPL-only crates/packages): `just notices` (part of
`just check`) fails when a Rust or frontend production dependency has a license
not on the allowlist in `about.toml`. Extending the allowlist is a reviewed change.

## Working agreements

- **Plan in GitHub issues** (`gh issue list`). Labels: `enhancement`, `bug`,
  `idea` (unrefined: agree the scope with the user before implementing),
  `packaging`, `macos`. Do not start work on an issue without agreeing its scope
  first; record the agreed scope in the issue. Reference the issue in commits
  (`Closes #N` when done). New ideas or follow-ups that come up go into new issues,
  not into docs.
- **Every issue goes through a reviewed PR.** When working on an issue, open a PR for
  it. Then spawn a fresh subagent to review it: give it the PR number and none of
  your own conclusions, so its review is unbiased. It posts its findings as inline
  PR comments. Check each comment against the code. Fix the ones that are correct.
  Reply to the ones that are wrong, explaining why, and reject them.
- **When to review again.** One full review per PR. A fresh reviewer always finds
  something, so further rounds need a reason: review again only when a fix is
  substantial (a new mechanism, a new dependency, a rework), and then only that
  change (name its commits), not the whole PR. Small, contained fixes need no new
  round. Stop when a round finds no correctness bugs; nits and rejected comments
  don't count.
- **Clean up after a merge.** Once a PR is merged, remove its worktree
  (`git worktree remove .claude/worktrees/<name>`) and delete its local branch
  (`git branch -D <branch>`; squash merges need `-D`). The remote branch is deleted
  by GitHub on merge. Then fast-forward the main checkout (`git fetch --prune`,
  `git merge --ff-only origin/main`).
- **Decision records:** a significant decision (architecture, product behaviour,
  dependencies, data formats, user-visible conventions) gets a record in
  `docs/decisions/` in the same change: copy `template.md` to the next number, add
  it to the index in `docs/decisions/README.md`. A changed decision gets a new
  record and the old one is marked `Superseded by NNNN`; small additions to an
  existing decision may be a dated line in it.
- **Keep `docs/product.md` and `docs/architecture.md` current** when features or
  structure change, and the user-facing `README.md` when behaviour or configuration
  changes.
- **Keep the offline manual current** in the same change whenever user-facing
  features, behavior, commands, shortcuts or configuration change. Edit
  `crates/nvim/runtime/doc/querymoon.txt` and regenerate the bundled tags with
  `NVIM_LOG_FILE=/dev/null nvim --headless -u NONE -i NONE +'helptags crates/nvim/runtime/doc' +qa`.
- Prefer small vertical slices that can be run and looked at over broad scaffolding.
- Keep Rust and frontend code formatted and lint-clean.
- **Types crossing the Tauri boundary are defined once, in Rust.** Give a new one
  `#[cfg_attr(feature = "ts", derive(ts_rs::TS))]` (and a root entry in
  `crates/app/src/bindings.rs` if nothing listed uses it). Then import it in
  `ui/src/backend.ts` from the generated bindings; never mirror it by hand
  (decision record 0035).
- **Tests are part of every change.** Coverage minimum is 70% (line coverage, Rust and
  frontend measured separately) and CI fails below it. Keep logic out of thin glue
  layers (Tauri commands, React components, nvim/webview I/O) so it stays testable;
  exclusions from coverage need a reason and stay minimal.
- DB integration tests run against real engines (SQLite in-process, PostgreSQL in a
  container/service in CI).

## Commands

Requirements: Neovim 0.13+ (also for the tests), rustup (toolchain + components come from `rust-toolchain.toml`),
`cargo install cargo-llvm-cov`, `cargo install --locked cargo-about --features cli`, Node 24 (pinned in `.node-version`; no other version is supported), pnpm, `just`,
on Linux the WebKitGTK 4.1 dev packages.

```
just                # list recipes
just install        # install frontend dependencies
just dev            # run the app with hot reload
just bindings       # TypeScript types from the Rust types (lint/typecheck/build run it)
just build          # release binary, no installer
just fmt            # format Rust + frontend in place
just lint           # clippy (-D warnings), biome, tsc
just test           # all tests (test-rust / test-ui for one side)
just coverage       # tests with coverage, fails below 70% (reports in coverage/)
just coverage-html  # browse Rust coverage
just coverage-summary  # markdown coverage table (after `just coverage`)
just check          # everything CI runs — run before committing
just set-version X.Y.Z  # bump the version everywhere (see docs/releasing.md)
just notices        # third-party license notices + license allowlist check
just bundle-deb     # .deb package (Linux); bundle-macos for the macOS app
just demo-db        # (re)build testdata/demo/demo.sqlite from seed.sql (needs the sqlite3 CLI)
```

CI: `.github/workflows/ci.yml` (GitHub Actions, shared setup in
`.github/actions/setup`). Linux runs `just check` with a PostgreSQL service, macOS
runs `just lint test`; both build.

Logging: `QUERYMOON_LOG=debug just dev` (tracing directive syntax, default `info`).
Sandbox a dev run: `XDG_CONFIG_HOME=/tmp/x/cfg XDG_DATA_HOME=/tmp/x/data just dev`, or
just `QUERYMOON_WORKING_DIR=/tmp/demo just dev` to only redirect the working directory.
PostgreSQL integration tests run when `QUERYMOON_TEST_POSTGRES_URL` is set (CI sets it).
Locally, e.g.:
`docker run -d --rm --network host --name querymoon-test-pg -e POSTGRES_PASSWORD=querymoon -e POSTGRES_INITDB_ARGS=--auth-host=scram-sha-256 postgres:17 -c port=54329 -c listen_addresses=127.0.0.1`
then `QUERYMOON_TEST_POSTGRES_URL=postgres://postgres:querymoon@127.0.0.1:54329/postgres just test`
(host networking because rootless/bridged container networking fails on some
machines; `scram` so wrong passwords are actually rejected).
MySQL and MariaDB integration tests run against each server whose URL is set
(CI sets both). Locally, e.g.:
`docker run -d --rm --network host --name querymoon-test-mysql -e MYSQL_ROOT_PASSWORD=querymoon mysql:8.0 --port=33069 --bind-address=127.0.0.1 --mysqlx=OFF`
and
`docker run -d --rm --network host --name querymoon-test-mariadb -e MARIADB_ROOT_PASSWORD=querymoon mariadb:10.11 --port=33070 --bind-address=127.0.0.1`
then `QUERYMOON_TEST_MYSQL_URL=mysql://root:querymoon@127.0.0.1:33069 QUERYMOON_TEST_MARIADB_URL=mysql://root:querymoon@127.0.0.1:33070 just test`.

In a sandbox where Neovim cannot write to its state directory, set
`NVIM_LOG_FILE=/dev/null` for every command that launches Neovim, including
`nvim --version`, Cargo tests and `just check`. Otherwise Neovim falls back to
creating `nvim.log` in the current directory. For debugging, point the variable
at a writable temporary file outside the checkout instead.

When driving a dev run from scripts, identify the app's processes by exact name or
parent (`pgrep -x querymoon`, `pgrep -P <pid>`), never with `pgrep -f <pattern>`:
the pattern also matches the shell running the script.
Rust coverage exclusions are listed with reasons in the `justfile`; frontend ones in
`vite.config.ts`.

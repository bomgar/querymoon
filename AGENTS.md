# querymoon

Read the relevant decisions in docs/decisions/ before changing an area.
docs/product.md covers goals and docs/architecture.md maps flows.
Keep real Neovim with user config. Route editor SQL through the in-process LSP.
Keep secrets out of TOML. Generate TypeScript wire types from Rust (ADR 0035).

- Agree scope before starting, record it in a GitHub issue, and file new ideas
  separately. Prefer small runnable slices. Add tests, keep logic out of glue,
  justify coverage exclusions and review license allowlist changes.
- Keep product and architecture current. For user-facing changes update README.md
  and crates/nvim/runtime/doc/querymoon.txt, then run `just helptags`.
  Record significant decisions in the same change per docs/decisions/README.md.
- Run `just check` before committing. Reference the issue (`Closes #N` when done).
  Open a PR for every issue. Spawn a fresh reviewer with only the PR number and
  ask for inline comments. Verify each, fix valid findings and explain rejections
  in replies. Only re-review substantial fixes, limited to their named commits.
  Stop once no correctness bugs remain.
- Create issue worktrees under `.worktrees/` in the main checkout.
- After merge remove the issue worktree, delete its local branch (squash may need
  `git branch -D`), then `git fetch --prune` and `git merge --ff-only origin/main`
  in the main checkout.

Run `just` for tasks. Use `just dev-isolated` for disposable runs.
Outside just, set `NVIM_LOG_FILE=/dev/null` in sandboxes even for version checks.
Identify processes with `pgrep -x querymoon` or `pgrep -P <pid>`, never `pgrep -f`.

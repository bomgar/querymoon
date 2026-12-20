# 0022. Packaging and distribution

- Status: Accepted
- Date: 2026-12-16

## Context

Others should be able to install and update the app on Linux and macOS without an
Apple developer account.

## Decision

- **Semantic versioning**, one version for Cargo, `package.json` and the bundle
  (`just set-version`, checked by `just version-check` in CI).
- **Release on tag `vX.Y.Z`** (GitHub Actions): checks the version, builds, and
  publishes a GitHub Release with `SHA256SUMS`; tags with `-` are pre-releases;
  starting the workflow by hand is a dry run.
- **Linux:** `.deb` built on Ubuntu 22.04 (older glibc); it only recommends Neovim
  (distributions ship versions older than 0.13). An **AUR** package
  `querymoon-bin` built from the `.deb` (maintained outside this repository, see
  the 2026-12-20 line).
- **macOS:** universal app (Apple Silicon + Intel), **ad-hoc signed, not
  notarized** (no developer account); installed from the release zip with the
  quarantine flag cleared. A **Homebrew cask** in a tap is prepared (published when
  `HOMEBREW_TAP_TOKEN` exists).
- **Updates via the package manager**; no in-app updater. Neovim is never bundled.
- Bundle identifier `dev.querymoon.app`.
- 2026-12-17: Releases are gated on a successful CI run for the tagged commit;
  pre-release tags (with `-`) skip Homebrew and AUR; workflow actions are pinned
  to commit SHAs (updated by Dependabot); the AUR host key is pinned (#51, #52).
- 2026-12-17: Every bundle ships `THIRD-PARTY-NOTICES.txt` (Rust crates via
  cargo-about, frontend production dependencies via `pnpm licenses`), generated at
  build time rather than committed so it cannot go stale; `.deb` under
  `/usr/share/doc/querymoon/`, macOS app under `Contents/Resources/`. The same
  step fails on a license outside the allowlist in `about.toml` and runs in
  `just check` (#59).
- 2026-12-20: The AUR package `querymoon-bin` is published and maintained by hand
  in its own AUR repository (template + `bump.sh`, like the maintainer's other AUR
  packages) instead of being rendered and pushed by the release workflow: no AUR
  SSH key in the repository secrets, and the package's history lives where AUR
  packages are maintained. Updating it is a manual step after each release
  without a `-` (#1). This supersedes the AUR parts of the 2026-12-17 line: no
  workflow job skips AUR for pre-releases and no AUR host key is pinned anymore.

## Consequences

- macOS users see Gatekeeper warnings unless they clear the quarantine flag.
- Open: Homebrew tap (#2), install tests (#3, #4); other formats (#28, #29).

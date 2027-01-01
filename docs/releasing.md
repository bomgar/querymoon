# Releasing

Versions follow [semantic versioning](https://semver.org/). One version is shared
by the Cargo workspace, `package.json` and the app bundle (Tauri reads it from
Cargo).

1. `just set-version X.Y.Z` (also updates `Cargo.lock`; `just version-check` runs in
   `just check` and CI).
2. Commit, push, wait for CI.
3. `git tag vX.Y.Z && git push origin vX.Y.Z`.

The [Release workflow](../.github/workflows/release.yml) then:

- checks the tag matches the version,
- checks that the [CI workflow](../.github/workflows/ci.yml) succeeded for the
  tagged commit (it waits while a CI run is still in progress and fails otherwise,
  so nothing is published from an untested commit),
- builds the `.deb` (Ubuntu 22.04, for older glibc) and the macOS universal app
  (ad-hoc signed, not notarized),
- publishes a GitHub Release with the files and `SHA256SUMS` (tags with a `-`, e.g.
  `v1.0.0-rc.1`, become pre-releases),
- for tags without a `-` only (pre-releases stay off the package managers),
  updates the Homebrew cask in `bomgar/homebrew-tap` if the `HOMEBREW_TAP_TOKEN`
  secret is set (a token allowed to push to that repository; not set up yet, so
  this step is skipped).

Starting the workflow by hand (Actions → Release → Run workflow) is a dry run: it
builds the packages and keeps them as workflow artifacts, but publishes nothing.

Actions in the workflows and in `.github/actions/setup` are pinned to commit SHAs
with a `# vX.Y.Z` comment; Dependabot bumps them. It also updates the Rust and
frontend dependencies (`.github/dependabot.yml`): monthly, in grouped pull
requests (Tauri, minor + patch, majors, security per ecosystem). The `tauri` crate
and `@tauri-apps/api` must agree on major.minor, so for a new Tauri minor combine
the Cargo and npm pull requests in one branch; `just check` fails until then.

## Third-party notices

Every bundle ships `THIRD-PARTY-NOTICES.txt` with the license texts of the Rust
crates linked into the binary and the frontend's production dependencies: in the
`.deb` under
`/usr/share/doc/querymoon/`, in the macOS app (and so the Homebrew cask) under
`querymoon.app/Contents/Resources/`.

`just notices` generates it into `target/notices/` (`bundle-deb` and
`bundle-macos` run it first). It is generated at build time, not committed, so it
always matches `Cargo.lock` and `pnpm-lock.yaml`. Sources:

- Rust: [cargo-about](https://github.com/EmbarkStudios/cargo-about) with
  `about.toml` and the template `packaging/licenses/rust.hbs` (release targets,
  no dev- or build-dependencies, our own crates are `publish = false` and left out).
- Frontend: `pnpm licenses list --prod --json` through
  `packaging/licenses/frontend-notices.mjs`, which copies each package's
  `LICENSE*`/`COPYING*`/`NOTICE*` files.
- Fonts: vendored in `ui/src/assets/fonts/` (JetBrains Mono, ADR 0037); the
  recipe appends each font's `OFL.txt`. They are not packages, so the allowlist
  check below does not see them: a new font needs a license checked by hand.
  When the woff2 files are replaced, update the version named in the recipe.

The Rust and frontend checks fail on a license not in the `accepted` list of `about.toml`, so `just
notices` is also the license check (`just check` runs it). To accept a new license,
add it to that list after checking it is compatible with Apache-2.0
distribution; a single crate can get an exception in its own section (as
`nvim-rs` has, see the comment there). Locally it needs `cargo install --locked
cargo-about --features cli`; CI installs it in `.github/actions/setup`.

The Homebrew cask template lives in [`packaging/`](../packaging);
`packaging/render.sh VERSION MACOS_SHA256 OUT_DIR` renders it (the workflow does
this).
Locally: `just bundle-deb`, `just bundle-macos` (on a Mac with both Rust targets).

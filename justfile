# querymoon task runner. `just` lists all recipes.
# `just check` runs exactly what CI runs.

set shell := ["bash", "-euo", "pipefail", "-c"]

# Minimum line coverage (percent), applied to Rust and frontend separately.
coverage_min := "70"

# Files excluded from Rust coverage, with reasons:
#   src/main.rs: binary entry point, only calls querymoon_lib::run().
rust_cov_ignore := 'src/main\.rs$'

default:
    @just --list

# Install frontend dependencies
install:
    pnpm install --frozen-lockfile

# Run the app in development mode (frontend hot reload + Rust rebuilds)
dev: bindings
    pnpm tauri dev

# Run with disposable configuration, data, state and cache; passwords stay in memory
dev-isolated: bindings
    #!/usr/bin/env bash
    set -euo pipefail
    root=$(mktemp -d)
    # XDG ignores relative paths.
    root=$(CDPATH= cd -- "$root" && pwd -P)
    trap 'rm -rf "$root"' EXIT
    export XDG_CONFIG_HOME="$root/config" XDG_DATA_HOME="$root/data"
    export XDG_STATE_HOME="$root/state" XDG_CACHE_HOME="$root/cache"
    export QUERYMOON_SECRETS=memory
    pnpm tauri dev

# Regenerate the bundled Neovim help index (`cquit`: +qa alone exits 0 after errors)
helptags:
    NVIM_LOG_FILE="${NVIM_LOG_FILE:-/dev/null}" nvim --headless -u NONE -i NONE +'try | helptags crates/nvim/runtime/doc | catch | echo v:exception | cquit | endtry' +qa

# Regenerate the app icons listed in tauri.conf.json from assets/app-icon.png (assets/icon.png cut out and padded)
icons:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    pnpm tauri icon assets/app-icon.png -o "$tmp"
    jq -r '.bundle.icon[]' crates/app/tauri.conf.json | while read -r icon; do
        cp "$tmp/${icon#icons/}" "crates/app/$icon"
    done

# Check architecture, decision records and bundled help without modifying the checkout
contracts:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo metadata --locked --no-deps --format-version=1 | node scripts/contracts.test.mjs
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    cp crates/nvim/runtime/doc/*.txt "$tmp/"
    (cd "$tmp" && NVIM_LOG_FILE="${NVIM_LOG_FILE:-/dev/null}" nvim --headless -u NONE -i NONE +'try | helptags . | catch | echo v:exception | cquit | endtry' +qa)
    diff -u crates/nvim/runtime/doc/tags "$tmp/tags" || { echo "Run just helptags"; exit 1; }

# Build a release binary (no installer bundles)
build:
    pnpm tauri build --no-bundle

# Build the .deb package (Linux); lands in target/release/bundle/deb/
bundle-deb: notices
    pnpm tauri build --bundles deb

# Build the macOS app for Apple Silicon and Intel (needs both Rust targets);
# lands in target/universal-apple-darwin/release/bundle/macos/
bundle-macos: notices
    pnpm tauri build --target universal-apple-darwin --bundles app

# Third-party license notices for the bundles (target/notices/THIRD-PARTY-NOTICES.txt);
# fails when a Rust or frontend production dependency has a license not accepted
# in about.toml. From the app crate: crates/testdb is not shipped.
notices:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p target/notices
    cargo about generate --manifest-path crates/app/Cargo.toml --locked --fail \
        packaging/licenses/rust.hbs -o target/notices/rust.txt
    pnpm licenses list --prod --json \
        | node packaging/licenses/frontend-notices.mjs about.toml > target/notices/frontend.txt
    {
        echo "querymoon $(just version): third-party notices"
        echo
        echo "querymoon is licensed under Apache-2.0. It includes the third-party software"
        echo "listed below, under the licenses reproduced here."
        echo
        cat target/notices/rust.txt
        echo
        cat target/notices/frontend.txt
        echo
        echo "Fonts"
        echo
        echo "The app bundles the following fonts (vendored in ui/src/assets/fonts/)."
        echo
        printf '=%.0s' {1..80}; echo
        echo "JetBrains Mono 2.304 (OFL-1.1)"
        echo "https://github.com/JetBrains/JetBrainsMono"
        echo
        cat ui/src/assets/fonts/jetbrains-mono/OFL.txt
    } > target/notices/THIRD-PARTY-NOTICES.txt
    echo "target/notices/THIRD-PARTY-NOTICES.txt"

# Generate the frontend's TypeScript types from the Rust types
# (ui/src/generated/bindings.ts, not committed; typecheck and build run it too)
bindings:
    pnpm bindings

# Format all code in place
fmt:
    cargo fmt --all
    pnpm fmt

# Verify formatting without changing files
fmt-check:
    cargo fmt --all --check
    pnpm exec biome format .

# Lint and typecheck (warnings are errors)
lint: contracts
    cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
    pnpm lint
    pnpm typecheck

# Run all tests (database servers start in containers: needs Docker or Podman)
test: test-rust test-ui

test-rust:
    NVIM_LOG_FILE="${NVIM_LOG_FILE:-/dev/null}" cargo test --workspace --all-features --locked --no-fail-fast

test-ui:
    pnpm test

# Measure coverage and fail below the minimum; reports land in coverage/
coverage: coverage-rust coverage-ui

coverage-rust:
    mkdir -p coverage/rust
    NVIM_LOG_FILE="${NVIM_LOG_FILE:-/dev/null}" cargo llvm-cov --workspace --all-features --locked \
        --ignore-filename-regex '{{rust_cov_ignore}}' \
        --lcov --output-path coverage/rust/lcov.info \
        --fail-under-lines {{coverage_min}}
    cargo llvm-cov report --ignore-filename-regex '{{rust_cov_ignore}}' --summary-only

coverage-ui:
    pnpm coverage --coverage.thresholds.lines={{coverage_min}}

# Print line coverage of both parts as a markdown table (run after `just coverage`)
coverage-summary:
    #!/usr/bin/env bash
    set -euo pipefail
    rust=$(cargo llvm-cov report --ignore-filename-regex '{{rust_cov_ignore}}' --json --summary-only | jq '.data[0].totals.lines.percent')
    ui=$(jq '.total.lines.pct' coverage/ui/coverage-summary.json)
    echo "| Part | Line coverage | Minimum |"
    echo "|---|---:|---:|"
    printf '| Rust | %.1f%% | %s%% |\n' "$rust" "{{coverage_min}}"
    printf '| Frontend | %.1f%% | %s%% |\n' "$ui" "{{coverage_min}}"

# Open the Rust coverage report as HTML
coverage-html:
    NVIM_LOG_FILE="${NVIM_LOG_FILE:-/dev/null}" cargo llvm-cov --workspace --all-features --ignore-filename-regex '{{rust_cov_ignore}}' --open

# (Re)build the demo SQLite database testdata/demo/demo.sqlite from testdata/demo/seed.sql
demo-db:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp=$(mktemp testdata/demo/.demo.sqlite.XXXXXX)
    trap 'rm -f "$tmp"' EXIT
    rm -f "$tmp"
    sqlite3 -bail "$tmp" < testdata/demo/seed.sql
    mv -f "$tmp" testdata/demo/demo.sqlite
    echo "testdata/demo/demo.sqlite ($(du -h testdata/demo/demo.sqlite | cut -f1))"

# Everything CI runs: versions, formatting, lints, license allowlist, tests with coverage gate
check: version-check tauri-versions fmt-check lint notices coverage

# The version (from the Cargo workspace; the app bundle uses it too)
version:
    @sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml

# Set the version everywhere (semantic versioning), e.g. `just set-version 0.2.0`
set-version new:
    #!/usr/bin/env bash
    set -euo pipefail
    if ! [[ "{{new}}" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
        echo "not a semantic version: {{new}}" >&2
        exit 1
    fi
    sed -i.bak '/^\[workspace.package\]/,/^\[/s/^version = ".*"/version = "{{new}}"/' Cargo.toml
    sed -i.bak 's/^  "version": ".*",$/  "version": "{{new}}",/' package.json
    rm -f Cargo.toml.bak package.json.bak
    cargo update --workspace --quiet
    just version-check

# Fail unless Cargo, package.json (and the release tag, if given) agree
version-check tag="":
    #!/usr/bin/env bash
    set -euo pipefail
    cargo=$(just version)
    node=$(jq -r .version package.json)
    if [ "$cargo" != "$node" ]; then
        echo "version mismatch: Cargo.toml $cargo, package.json $node" >&2
        exit 1
    fi
    if [ -n "{{tag}}" ] && [ "{{tag}}" != "v$cargo" ]; then
        echo "tag {{tag}} does not match version $cargo" >&2
        exit 1
    fi
    echo "version $cargo"

# Fail unless the tauri crate and @tauri-apps/api agree on major.minor
# (`tauri build` requires it, but only runs for releases)
tauri-versions:
    #!/usr/bin/env bash
    set -euo pipefail
    crate=$(sed -n '/^name = "tauri"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)
    api=$(sed -n "s/^  '@tauri-apps\/api@\([^']*\)':\$/\1/p" pnpm-lock.yaml)
    if ! [[ "$crate" =~ ^[0-9]+\.[0-9]+\.[^[:space:]]+$ && "$api" =~ ^[0-9]+\.[0-9]+\.[^[:space:]]+$ ]]; then
        echo "expected one version each: tauri '$crate', @tauri-apps/api '$api'" >&2
        exit 1
    fi
    if [ "$(cut -d. -f1,2 <<< "$crate")" != "$(cut -d. -f1,2 <<< "$api")" ]; then
        echo "Tauri version mismatch: crate $crate, @tauri-apps/api $api; update both together" >&2
        exit 1
    fi
    echo "tauri $crate, @tauri-apps/api $api"

# Generate SQLite schemas for large tree benchmarks
large-db:
    python3 testdata/large/generate.py 5000
    python3 testdata/large/generate.py 50000

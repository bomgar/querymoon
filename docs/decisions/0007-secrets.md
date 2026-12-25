# 0007. Secrets in the OS keychain or environment variables

- Status: Accepted
- Date: 2026-12-16

## Context

Connection files are meant to be versioned and shared, so they must never contain
passwords.

## Decision

- Passwords are stored with **`keyring-core`** in the native store (macOS Keychain,
  Secret Service on Linux): service `querymoon`, account = absolute connection
  directory. Alternatively `password = { env = "VAR" }` or `"none"`.
- A literal password in TOML is rejected with a hint.
- Tests use an in-memory store.

## Consequences

- Moving or renaming a connection directory loses the keychain link.
- Users without a Secret Service on Linux use env vars.
- 2026-12-18: a fourth source, `password = "prompt"`, asks in the app and keeps
  the password in memory until it quits; a rejected keychain password is asked
  for again and can update the keychain (ADR 0028).
- 2026-12-25 (#250). `QUERYMOON_SECRETS=memory` replaces the keychain with the
  in-memory store for one run. `just dev-isolated` sets it, since entries for its
  temporary directories could never be reached again.

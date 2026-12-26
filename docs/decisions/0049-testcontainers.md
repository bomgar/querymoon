# 0049. Test databases started by the tests (Testcontainers)

- Status: Accepted
- Date: 2026-12-25

## Context

The PostgreSQL, MySQL and MariaDB tests ran only when URL variables pointed to
servers. CI defined those as services; locally they had to be started by hand,
and without them the tests skipped and counted as passed (#252).

## Decision

- `crates/testdb` starts the servers with
  [Testcontainers](https://github.com/testcontainers/testcontainers-rs), locally
  and in CI: `postgres:17`, `mysql:8.0` and `mariadb:10.11`, on random ports and
  with their data in memory. PostgreSQL requires passwords over TCP.
- **Shared per test binary:** a server starts when a test first asks for it.
- **Cleanup by [Ryuk](https://github.com/testcontainers/moby-ryuk).** Rust never
  drops a static and the crate has no reaper (its `watchdog` handles signals
  only). We start Ryuk first and keep a connection to it. When the process ends,
  even by `SIGKILL`, Ryuk removes the session's containers and stops. It gets the
  Docker socket for this. Ryuk and the databases publish only their required
  TCP port on `127.0.0.1` to keep them off the local network. So a remote
  `DOCKER_HOST` and tests inside a container are not supported and fail with an
  error that says so.
  Rejected: a server per test (slow) and removing
  containers in the `justfile` (misses a plain `cargo test`).
- **No Docker fails the tests**, on every machine. Only
  `QUERYMOON_SKIP_SERVER_TESTS=1` skips them; the macOS CI job sets it, as its
  runners have no Docker.
- **Podman** works through its API socket: `DOCKER_HOST=unix://...`. The socket
  mounted into Ryuk is taken from there, or found in the same order as
  Testcontainers does. If the daemon runs in a VM (always on macOS, and for
  sockets in the home directory) it is `/var/run/docker.sock` instead.
  `TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE` names another one.
- `querymoon-testdb` is a dev-dependency only (`just contracts` checks this).
  `just notices` starts from the app crate instead of the workspace, so the
  notices and the license allowlist keep covering what is shipped.

## Consequences

- `just test` and `just check` need Docker or Podman, and pull the images on the
  first run.
- Each test binary with server tests spends some seconds on starting servers.
- Image versions are changed in one place, `crates/testdb/src/lib.rs`.

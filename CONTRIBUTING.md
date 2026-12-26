# Contributing to querymoon

Agree on the scope in a [GitHub issue](https://github.com/bomgar/querymoon/issues)
before starting. File separate issues for new ideas. Read the relevant
[decision records](docs/decisions/README.md) and use the
[architecture guide](docs/architecture.md) to find the code involved.

## Set up a checkout

Follow [Running from source](README.md#running-from-source) and install
Neovim 0.13 or newer. The [CI setup](.github/actions/setup/action.yml) lists
the additional coverage and license tools needed for `just check`.

Run `just` to list tasks. Use `just dev-isolated` to try changes with a
disposable workspace and in-memory passwords. With `sqlite3` installed,
`just demo-db` rebuilds the sample database at `testdata/demo/demo.sqlite`.

## Run the tests

`just test` and `just check` start PostgreSQL, MySQL and MariaDB automatically.
The first run pulls the container images. Use a local Docker daemon or Podman.
Remote Docker hosts and running the tests inside a container are unsupported.

For rootless Podman on Linux with systemd, enable the socket and point the
tests at it in the same shell.

```sh
systemctl --user enable --now podman.socket
export DOCKER_HOST="unix://$XDG_RUNTIME_DIR/podman/podman.sock"
just test
```

Without a container runtime, the server tests fail. To run the remaining
tests, including SQLite, use `QUERYMOON_SKIP_SERVER_TESTS=1 just test`.
See [ADR 0049](docs/decisions/0049-testcontainers.md) for how the tests
share and clean up servers.

## Submit a change

- Add tests for changed behavior. Run `just check` before committing.
- Keep the [product overview](docs/product.md) and architecture guide current.
  Record significant decisions in the same change.
- For user-facing changes, update the [README](README.md) and
  [Neovim help](crates/nvim/runtime/doc/querymoon.txt), then run `just helptags`.
- Reference the issue in your commit and open a pull request. Use `Closes #N`
  in the pull request when it completes the issue.

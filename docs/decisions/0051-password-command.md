# 0051. Passwords from a command, renewed when the server rejects them

- Status: Accepted
- Date: 2026-12-26

## Context

Some servers take a short-lived token as the password, printed by a CLI tool that
may first open a browser for a login. Copying it into the password dialog has to be
repeated whenever it expires (#258). A session also opens connections long after it
started (ADR 0009), when its first token may have expired.

## Decision

This extends ADR 0007 and ADR 0028.

- **New source `password = { command = ["program", "argument"] }`** for PostgreSQL
  and MySQL/MariaDB. The program runs directly; its trimmed stdout is the password.
  Rejected: a shell command line, which adds quoting and expansion rules that differ
  between shells. The dialog splits a line into words and expands nothing, except that
  `$'\r'` outside quotes is a carriage return: a textarea turns CR and CRLF into LF, so
  editing would otherwise change saved arguments. Other `$'…'` forms are rejected.
- **One key per password table**, `command` or `env`. Other keys are an error, because
  the next save would silently drop them.
- **Environment.** `PATH` is extended like Neovim's, for desktop launchers. The command
  runs in the connection directory, which is also where relative program paths
  start, like SQLite paths (the home directory for an unsaved connection).
- **Running.** Five minutes at most. The window shows a dialog with Cancel once it
  takes half a second, without taking the focus from a browser. Typed keys do not
  cancel it: Cancel has no focus at first, and Escape does nothing. The command has its
  own process group, and cancel, timeout and quitting end the whole group, so no
  login helper stays behind holding a port. A browser started by the command itself is
  part of that group and closes too; one that was already running is not affected.
  After the command ends, programs it left running are neither waited for nor ended.
- **Errors** show the exit status and the end of stderr. Stdout never appears in errors
  or logs.
- **Tokens stay in memory**, per connection, server (user, host, port), `ssl_mode` and
  command.
  Disconnecting keeps them; deleting the connection or saving another command drops
  them. A token is used until the server rejects it. Then the command runs again and
  the connect is retried once; a second rejection is the server's error, without the
  password dialog.
- **Sessions hold a token source, not a token.** The drivers ask it for each connection
  they open. Rejected: reconnecting the whole session, which would lose `SET`, temp
  tables and open results.
- **What counts as rejected:** PostgreSQL `28P01`, and `28000` when its source routine is
  `auth_failed` (PAM, LDAP) or not given (proxies). `28000` also reports a missing
  `pg_hba.conf` entry or a role that may not log in, where a token does not help.
  MySQL `1045` and MariaDB's `1698`. `prompt` and `keyring` keep the narrower rule of
  ADR 0028.
- **Who runs it:** the same actions that may ask for a password (ADR 0028). Background
  work uses a token in memory. If that is rejected, it is dropped and background work
  waits, instead of failing to log in again and again. Reloading the tree because
  files changed is background work too (also for `prompt`): a command that writes
  files would otherwise start itself again. The last failure stays visible until
  `connection.toml` says something else; then it is forgotten and the tree shows
  "not connected" (#266). Actions waiting for the same connection share one run.
- **Cancelling a MySQL query** logs in for `KILL QUERY`. With an expired token the
  command runs first, and the kill is sent only if the run still goes on. A cancelled
  export keeps its session open until then, so the kill still finds its query.
- **MySQL's cleartext plugin** is enabled for these tokens, only over TLS: servers
  that check tokens elsewhere (cloud logins, PAM) cannot use a hash of them.
- **Approval before launch.** A pull or checkout can change connection files
  (ADR 0006). Show the server, `ssl_mode`, directory and exact argument list and wait for an
  explicit decision, including for Test. Cancel fails all waiters without launch.
  Remember approval in memory for the connection, server, `ssl_mode`, working
  directory and command until quit so token renewal can proceed without another prompt. Saving
  a different command or deleting the connection revokes approval. Approving a
  draft for Test leaves the saved command's approval alone. A weaker `ssl_mode`
  could expose the token, so it needs approval too. Approval covers
  the invocation only. Executables and files in the directory can still change.
- **Login and shutdown.** Recheck the saved config after a command login because
  the watcher can miss changes while a session is opening. Register the task and
  run together and block new runs during shutdown. Keep command diagnostics out
  of cancellation logs.

## Consequences

- A login refused for another reason that looks like a rejection runs the command
  once more than needed.
- TLS certificates are not verified (ADR 0008), so a cleartext token is protected from
  listeners, not from an impostor of the server.
- Closing an idle MySQL result with an expired token cannot stop its query; the rest of
  the result is read instead.
- Built-in cloud sign-in stays separate (#10).

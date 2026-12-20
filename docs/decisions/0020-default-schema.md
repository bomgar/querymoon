# 0020. Default schema per PostgreSQL connection

- Status: Accepted
- Date: 2026-12-16

## Context

Many databases keep their tables in one non-`public` schema; qualifying every name
is tedious and makes SQL files less portable.

## Decision

- Chosen in the tree ("Use as default schema"), **per connection**, shown **bold**;
  stored as `default_schema` in `connection.toml` (travels with the SQL files; the
  connection dialog leaves it untouched).
- `search_path` becomes `<schema>, public` on both connections; a change applies
  at once to the metadata connection and before the next statement on the
  execution connection; the catalog reloads.
- **A manual `SET search_path` wins** until reconnect (or until the default is
  changed again).
- PostgreSQL only.

## Consequences

- Per-file overrides (#30) and other session settings (#31) are ideas for later.

2026-12-18: MySQL connections use the same mechanism for their default database
(stored as `database`, applied with `USE`); see ADR 0030.

2026-12-19 (#104): `SET` is transactional in PostgreSQL, so a default changed while
a transaction is open is set inside it (its statements use it) and set again once
the transaction has ended, since a rollback undoes it; in a failed transaction it
waits for the rollback. It counts as applied only once a `SET` (or MySQL `USE`)
outside a transaction succeeded; a failed attempt is retried before the next
statement. A user's own `SET search_path` inside that same transaction is
therefore replaced when the transaction ends. The app's begin, commit and rollback
apply it too (before `begin`, after `commit`/`rollback`), since with auto-commit off
every run starts in a transaction. Known limitation: rolling back to a savepoint
made before the default was set undoes it while the transaction stays open; it is
set again once the transaction ends (detecting this would mean overriding the
user's own `SET`s).

2026-12-20 (#125): with an open session the server applies the new default first;
only once it accepted it is `connection.toml` written, so a default the open
session cannot apply (rejected, or its connection lost) is not saved; without an
open session it is saved unchecked. If the write fails, the session goes back to
the saved default. Concurrent changes are serialised.

# 0030. MySQL and MariaDB: one driver, databases as the schema level

- Status: Accepted
- Date: 2026-12-18

## Context

MySQL and MariaDB are among the most used databases; querymoon spoke only
PostgreSQL and SQLite (#86). The two servers share their wire protocol and most
of their SQL, and differ in details (MariaDB's `RETURNING` and anonymous
blocks, MySQL's functional index parts and `JSON` type). A MySQL "database" is
what PostgreSQL calls a schema: one connection can query across all of them.

## Decision

- **One engine, `engine = "mysql"`**, for MySQL 8.0+ and MariaDB 10.11+, with
  `host`, `port` (3306), `user`, `ssl_mode`, `password` (every source,
  `prompt` included, ADR 0028) and an optional `database`. The dialog calls it
  "MySQL / MariaDB". One SQL dialect (`Dialect::Mysql`) serves both; the session
  tells them apart where the catalog differs (`version()` contains `MariaDB`).
- **Driver: `mysql_async`** (MIT/Apache-2.0), without default features: pure-Rust
  compression (`minimal-rust`, no system zlib) and native-tls like the PostgreSQL
  driver (ADR 0008). `ssl_mode` has libpq's meaning: `prefer` tries TLS and
  falls back to a plain connection when the server offers none, `require`
  refuses such a server; certificates are not verified.
- **Databases are the schema level.** Tree: connection → databases → Tables /
  Views → relations → Columns / Indexes. A connection sees every database the
  user may access (`information_schema.schemata`, without `mysql`,
  `information_schema`, `performance_schema` and `sys`). There is no database
  switch (ADR 0029): none is needed.
- **`database` is the default database** (ADR 0020's mechanism): "Use as
  default database" in the tree writes `database` in `connection.toml` (the
  dialog edits the same key) and runs `USE` on both connections (on the
  execution connection before its next statement; a manual `USE` wins until the
  default changes again). MySQL cannot leave a database: clearing the default
  reconnects the metadata connection and leaves the execution connection where
  it is until it reconnects.
- **Execution** over the text protocol (values as text, like the `mysql`
  client). An open result borrows its connection in `mysql_async`, so the
  execution connection lives in a task of its own that takes commands over a
  channel and keeps the open result while waiting for the next one. Paging by
  backpressure as with PostgreSQL; `net_write_timeout` is raised to a day so the
  server does not drop a result that is looked at for a while. A result closed
  early (another statement, commit, close) is killed with `KILL QUERY` from a
  separate connection, then drained; cancel uses the same. A killed statement
  does not fail a MySQL transaction, so no savepoint is needed (unlike ADR
  0027's PostgreSQL case). Of a `CALL`, the first result set with columns is
  shown. Data-modifying statements (`RETURNING`, MariaDB) keep the 10 000-row
  cap.
- **Transactions** (ADR 0027): the state comes from the server's status flags
  (`SERVER_STATUS_IN_TRANS`) in the OK packet of a `DO 0` probe; while a result
  is open, the state before it. MySQL has no failed state: an error leaves the
  transaction open; DDL commits implicitly, which the probe shows.
- **Live checks** prepare the statement on the metadata connection (nothing
  runs). Syntax errors (1064) are errors positioned at the text MySQL quotes
  ("near '...' at line n"); other problems are warnings; statements that cannot
  be prepared (1295, e.g. `LOCK TABLES`) are not checked.
- **Passwords:** a rejected password is error 1045; it is asked for again like
  PostgreSQL's `28P01`. A typed password belongs to user, host and port.
- **Statement splitter:** backtick identifiers, strings with backslash escapes,
  `#` and `-- ` comments, `/*! ... */` and `/*+ ... */` kept as statement text,
  `BEGIN ... END` bodies of `CREATE PROCEDURE / FUNCTION / TRIGGER / EVENT`
  (and MariaDB's `BEGIN NOT ATOMIC`), where `END IF`, `END LOOP`, `END WHILE`
  and `END REPEAT` do not close the body. `DELIMITER` (a client command) is not
  supported: write bodies without it.
- **Catalog** from `information_schema`; built-in functions are a fixed list
  (MySQL has no catalog of them). Reserved words: MySQL 8.0's list plus
  MariaDB's `OFFSET`; names are quoted with backticks.
- **Export** marks its session read-only with `SET SESSION TRANSACTION READ ONLY`.
- Integration tests run against both servers in containers they start
  (ADR 0049).

## Consequences

- Each change to a MySQL feature is tested against two servers.
- The default database is shared with the dialog: editing it in either place
  changes the same `database` key.
- `DELIMITER`-style scripts (as written for the `mysql` client) need the
  `DELIMITER` lines removed.

2026-12-29 (#272). MySQL and MariaDB expose the final packet's information
and warning count when the result ends. The execution worker reads the
server's retained warning text with `SHOW WARNINGS` only for runs that
request messages, when the final packet reports warnings or the statement
returns a server error. Error packets lack a warning count. The statement
already shows the terminal error, so Messages omits it. The extra round
trip can affect later `ROW_COUNT()` and `FOUND_ROWS()` calls. An
interrupted result may never deliver its final packet. The driver has no
stream of intermediate progress updates.

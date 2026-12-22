# 0040. The DDL of tree objects: shown in Neovim, copied, saved or appended

- Status: Accepted
- Date: 2026-12-22

## Context

Seeing how a table, view, function or index is defined meant writing catalog
queries by hand (#21). The definition is SQL, so it belongs where SQL is read
and kept: in Neovim and in the connection's SQL files. The engines differ in
what they can print: MySQL has `SHOW CREATE`, SQLite keeps the statements as
written, PostgreSQL has `pg_get_*def` functions for some objects but none for
tables or sequences.

## Decision

- **From the tree.** The context menu of a table, view, function, procedure,
  sequence, index, named constraint or trigger has **Show DDL**, **Copy DDL**,
  **Save DDL to new SQL file…** and **Append DDL to SQL file ▸** (a submenu of
  the connection's SQL files, loaded when it opens). The webview names the
  object (`DdlObject`: schema, relation, name; a routine's identity arguments,
  which tell PostgreSQL overloads apart; a constraint's kind, which tells a
  MySQL unique key and foreign key of the same name apart); the backend reads
  the DDL on a session of its own (see PostgreSQL below), closed afterwards.
  A routine's arguments are as the tree printed them, with the connection's
  `search_path`: PostgreSQL finds the routine with that path before clearing
  it.
- **Show** opens a read-only floating window in Neovim, the same kind as the
  edit preview (ADR 0032: `filetype=sql`, its size and padding), with `q` or
  `<Esc>` to close; nothing waits for an answer, so it is opened through the
  UI bridge, not the language server. One at a time: a new one replaces it.
  Saving and appending stay in the tree, not keys in that window.
- **Copy** goes to the clipboard in the backend (ADR 0019).
- **Save** asks for a name (prefilled with the object's name) like "New SQL
  file…", writes the DDL into the connection's `sql/` and opens the file.
- **Append** adds the DDL after a blank line. When Neovim has the file loaded,
  it goes into the buffer, unsaved and undoable as one change, so it never
  clashes with unsaved edits; otherwise into the file on disk. The file is
  opened afterwards.
- **What the DDL is**, as statements with a blank line between them:
  - SQLite: the statements in `sqlite_schema` as written; a table or view
    with its indexes and triggers. Constraints, and the indexes SQLite creates
    for them, are part of the table's statement: the tree offers no DDL for
    them.
  - MySQL / MariaDB: `SHOW CREATE TABLE | VIEW | FUNCTION | PROCEDURE |
    TRIGGER | SEQUENCE` as printed (`DEFINER` included); a table with its
    triggers. An index or constraint is its line of `SHOW CREATE TABLE`, as
    `ALTER TABLE … ADD …`.
  - PostgreSQL: put together from the catalog in the form `pg_dump` writes:
    `CREATE TABLE` from the columns (type, collation, default, identity,
    generated, `NOT NULL`; an identity with its sequence's options) and `pg_get_constraintdef`, partitions as
    `PARTITION OF … FOR VALUES`, `INHERITS`, `PARTITION BY`, storage options,
    foreign tables with server and options, unlogged tables; then the
    sequences owned by its columns (before the table, so `serial` defaults
    work), indexes (`pg_get_indexdef`), then foreign keys and `NOT VALID`
    constraints as `ALTER TABLE … ADD CONSTRAINT` (a foreign key may need a
    unique index of the table; in `CREATE TABLE` a `NOT VALID` constraint
    would be validated), triggers (`pg_get_triggerdef`, with
    `DISABLE` / `ENABLE REPLICA | ALWAYS`), row-level security and policies,
    and comments. Views and materialized views from `pg_get_viewdef`,
    routines from `pg_get_functiondef`, sequences from `pg_sequence` (with
    `OWNED BY`). An index a constraint created is shown as that constraint.
    Identifiers are quoted by the server (`format('%I')`). The server
    qualifies names relative to the `search_path`, so the DDL is read with an
    empty one, as `pg_dump` does, on a session of its own (the shared
    metadata session keeps the connection's default schema): every name is
    qualified. Not included:
    owners, grants, tablespaces, statistics settings, aggregates (refused with
    a message).
  - Rejected: running `pg_dump --schema-only` — it must be installed, match
    the server's version, and gets its own connection and password.

## Consequences

- The PostgreSQL DDL is our code and can miss rarely used options; an
  integration test runs the DDL of every kind of object in an empty schema and
  checks the objects come back with the same DDL.
- Statements are qualified as the engine prints them: PostgreSQL's with their
  schema, MySQL's and SQLite's without.
- Follow-ups: the DDL of a whole schema or database (#211), ER diagrams (#210).
  SQL templates for a table (#160) can reuse the same actions.

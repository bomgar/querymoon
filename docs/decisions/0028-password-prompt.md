# 0028. A password that is asked for and kept until restart

- Status: Accepted
- Date: 2026-12-18

## Context

Passwords come from the keychain, an environment variable or nowhere (ADR 0007).
Some users do not want a database password stored at all (shared machines,
company policy), and an environment variable has to be set before the app starts.
A wrong stored password only showed as an error, to be fixed in the connection
dialog (#81).

## Decision

- **New source `password = "prompt"`**, "Ask (keep until restart)" in the
  connection dialog. The password is never written anywhere; it stays in memory
  until the app quits. Disconnecting keeps it; deleting the connection, or saving
  it with another source, drops it. It is kept for the server it was typed for
  (user, host, port): changing one of them asks again.
- **Asking.** When a session has to connect and no password is known, the app
  shows a password dialog. The backend emits a `password-request` event and waits
  for the `password_answer` command; `password_requests` lists open requests (for
  a reloaded webview). The window is focused first, since the action may have
  been started in Neovim.
  - Only actions the user started ask: expanding the tree, a run (also from
    Neovim), an export, Commit/Rollback, Test connection. **Background work**
    (live checks, completion/hover catalogs, closing an idle result) never asks;
    it waits silently until an action made the password known.
  - Several actions waiting for the same connection share **one dialog**.
  - **Cancel** aborts the action, which fails with "no password given".
- **The connection dialog takes the password** for a `prompt` source as well:
  Test connection uses it, and saving keeps it in memory (`PasswordChange::Remember`;
  a password stored in the keychain earlier is removed). Left empty, the app asks
  when it connects.
- **A `prompt` connection's password is never stored**: its password dialog
  offers no "Save in keychain" (only `keyring` connections do, below).
- **Rejected passwords** (PostgreSQL `28P01`, or a password the server requires
  but none was sent) are asked for again, saying that the password was wrong, for
  `prompt` *and* `keyring` connections; for `keyring`, "Save in keychain" starts
  ticked, so the stored password is updated. A password typed without saving
  comes before the keychain for that run of the app. `env` and `none` keep the
  plain error. The driver reports this as `ConnectError::auth_failed`, so the
  decision does not depend on the message text.
- **Test connection** uses the password typed in the connection dialog; for a
  `prompt` source without one it asks like any action (and again if rejected).
  Its dialog offers no "Save in keychain": the form may be unsaved. A password it
  asked for is kept like any other.

Rejected: asking from Neovim (`vim.ui.input`) — runs also start from the result
panel and the tree, and a masked input is not dependable across user configs;
blocking the backend on a modal without a cancel path — every waiting action needs
an answer.

## Consequences

- A connection with a typed password reconnects (e.g. after a lost connection or
  a changed `default_schema`) without asking again until the app quits.
- Switching databases on the same server (#11) can reuse the kept password: it is
  tied to user, host and port, not the database.
- Live checks of a `prompt` connection start once a run or the tree connected it.

2026-12-18: after trying it, the connection dialog takes the password of a
`prompt` source (Test connection works, saving keeps it in memory), and the
password dialog of a `prompt` connection no longer offers "Save in keychain" (it
used to switch the source to `keyring`): asking means kept until restart.

2026-12-26 (#258): the rules for who may ask also decide when a password command
runs; its passwords are replaced without a dialog (ADR 0050).

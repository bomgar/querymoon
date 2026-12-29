# 0052. A daily application log in XDG state

- Status: Accepted
- Date: 2026-12-29

## Context

Desktop launchers can hide stdout. If a file watcher or the language server
fails at startup, users need a way to find the warning even after the app
has finished loading.

## Decision

Write a plain text log under `$XDG_STATE_HOME/querymoon/` (ADR 0005).
Neovim can open a file directly on both supported platforms. Reading journald
on Linux and the unified log on macOS would require separate integrations
and would leave retention to system settings.

Keep stdout and apply `QUERYMOON_LOG` to both outputs. Omit potentially
sensitive payloads from the file. Use `tracing-appender` to rotate daily
at midnight UTC and retain the seven newest files. Instances share the
file and include their process IDs. Disposable runs use temporary state
(ADR 0007). Failure to open the file leaves stdout available.

Count warnings and errors in each process from startup. Opening the log
from the status bar or with `:QuerymoonLog` acknowledges that instance's
counts. If Neovim fails to start, include the log path in the error.

## Consequences

The file can contain entries from other instances. Readers can use the
process ID to follow one instance. A busy day or a verbose filter can produce
a large file because rotation has no size limit. Reopen the read-only buffer
to see new entries.

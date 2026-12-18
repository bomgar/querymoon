# 0024. Save modified buffers when closing

- Status: Accepted
- Date: 2026-12-17

## Context

Closing the app killed the embedded Neovim (stdin closed, `kill_on_drop`):
modified buffers were lost and swap files were left behind, which then prompt on
the next open. Restarting the editor did the same. Users of a database client
expect their SQL files to survive closing the window (#37).

## Decision

- **Save, then quit.** A window close (`CloseRequested`), an app exit request
  (`ExitRequested`, e.g. Cmd+Q on macOS) and an editor restart first ask Neovim,
  over RPC, to write every loaded, modified buffer whose `buftype` is `""` or
  `acwrite` (the buffers `:qall` refuses to abandon), then `:qall`. A clean quit
  leaves no swap files. The close is prevented until this finishes, then the app
  exits.
- The Lua lives in the plugin (`lua/querymoon/save.lua`) but is sent as source
  with the request, so saving works even without the plugin's runtime directory.
- **Never discard silently.** If a buffer cannot be written (no file name,
  read-only, write error, a failing `BufWriteCmd`/write hook, still modified after
  writing) or `:qall` refuses, Neovim keeps running, shows the first such buffer
  and an error (`vim.notify`), and the app stays open. Other buffers are still
  written. The user saves or discards (`:bdelete!`, `:qa!`) and closes again;
  once Neovim has exited, closing needs no further step.
- **Prompts.** If Neovim waits for the user (hit-enter, more, confirm, or a
  blocking prompt per `nvim_get_mode`), before or while saving, the app stays
  open: the prompt is visible and must be answered first. A save waiting behind
  the prompt continues once it is answered.
- **Timeout: 5 seconds.** If Neovim does not answer at all (hung, busy in a
  plugin) or the RPC connection fails, the app closes anyway and logs a warning:
  a broken Neovim must not keep the app open forever. Neovim is then killed, so
  its swap files keep the unsaved changes for recovery. An answer saying that
  buffers could not be written always keeps the app open, regardless of time.
- Rejected: a native "save changes?" dialog (the editor is Neovim, which already
  has its own ways to save or discard); forcing writes (`:write!`) on read-only
  buffers; discarding after the timeout even when Neovim answered.

## Consequences

- Closing takes as long as writing the files (format-on-save hooks included).
- A plugin's hidden, unnamed, modified buffer blocks closing until discarded, the
  same as with `:qa`.
- 2026-12-18: On macOS, the default Quit menu item (Cmd+Q, also the Dock and
  logout) terminates the app without an `ExitRequested` (tao implements no
  `applicationShouldTerminate:`), so nothing was saved (#92). The app menu's Quit
  is now our own item that requests the exit. Exits that still bypass the request
  (Dock, logout) save in `RunEvent::Exit` (`CloseGuard::last_save`, same timeout);
  nothing can be asked there, so open transactions end with the process and what
  cannot be saved stays in swap files.
- The decision logic is pure Rust (`QuitOutcome::may_close`, `CloseGuard`) and Lua,
  tested against a real headless Neovim.

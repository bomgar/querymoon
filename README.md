<p align="center"><img src="assets/logo.webp" alt="querymoon" width="480"></p>

# querymoon

A database client in the spirit of DBeaver / DataGrip whose editor is a real,
embedded **Neovim** with your own configuration. SQL features (execution,
diagnostics, completion) are provided through a built-in language server.

In the embedded editor, open **`:help querymoon`** for the offline manual,
including a first query and the command and shortcut reference.

> [!IMPORTANT]
> **querymoon runs your own Neovim config.** All SQL features (running queries,
> diagnostics, completion, hover) reach the editor through Neovim's LSP client, so
> **LSP has to work in `sql` buffers** with your config. If your config disables LSP
> for SQL, or a completion plugin is set up without the LSP source for `sql`,
> those features are missing. Before you start, read
> **[Neovim integration](#neovim-integration)**, especially
> **[Recommended plugins and settings](#recommended-plugins-and-settings)**.
> `:checkhealth querymoon` shows whether the language server is attached.

> **Status:** Early development. Supports PostgreSQL, MySQL, MariaDB and SQLite.

## Requirements

- **Neovim 0.13 or newer**, installed on the system (not bundled)
- Linux (WebKitGTK 4.1) or macOS

## Installing

Packages are attached to each [GitHub release](https://github.com/bomgar/querymoon/releases);
updates come through your package manager.

- **Debian / Ubuntu:** download `querymoon_<version>_amd64.deb`, then
  `sudo apt install ./querymoon_<version>_amd64.deb`. Distribution Neovim
  packages are often older than 0.13; install a current Neovim from
  [neovim.io](https://github.com/neovim/neovim/releases) and, if it is not on
  `PATH`, set `nvim = "…"` in the config.
- **Arch Linux:** install [`querymoon-bin`](https://aur.archlinux.org/packages/querymoon-bin)
  from the AUR, e.g. `yay -S querymoon-bin` or `paru -S querymoon-bin` (it
  repackages the release `.deb` and needs `neovim` 0.13 or newer).
- **macOS:** install Neovim (`brew install neovim`), download
  `querymoon_<version>_universal.app.zip` (Apple Silicon and Intel), unzip it
  and move `querymoon.app` to `/Applications`. The app is not notarized,
  so clear the quarantine flag once:
  `xattr -dr com.apple.quarantine /Applications/querymoon.app`.

## Running from source

Needs rustup, Node 24, pnpm and [`just`](https://github.com/casey/just).
Linux also needs WebKitGTK 4.1 development packages.

```sh
just install
just dev
```

## Configuration

`~/.config/querymoon/config.toml` (respects `XDG_CONFIG_HOME`, also on macOS).
Every key is optional:

```toml
# Where connections and their SQL files live.
# Default: ~/.local/share/querymoon
working_dir = "~/databases"

# Neovim executable. Default: searched on PATH and in common install locations
# (Homebrew, MacPorts, Nix, ~/.local/bin, …).
nvim = "/opt/homebrew/bin/nvim"

# Application pane focus. Linux defaults shown, macOS uses Ctrl+Cmd
# in place of Alt. Omit a key to keep its platform default.
[panes]
# left = "Alt+H"
# down = "Alt+J"
# up = "Alt+K"
# right = "Alt+L"
# previous = "Alt+P"

# Keys for running SQL, set in every SQL buffer (Neovim key notation).
# An empty string turns a mapping off. Shown are the defaults.
[keymaps]
history = ""                # optional normal-mode key for :QuerymoonHistory
explain = "<C-F5>"
explain_analyze = "<C-S-F5>" # executes a read-only query
run_statement = "<C-CR>"    # normal mode: the statement under the cursor
run_selection = "<C-CR>"    # visual mode: the selection
run_file = "<C-S-CR>"       # normal mode: the whole file
cancel = "<C-F2>"           # normal mode: cancel the running query
commit = "<C-F3>"           # normal mode: commit the connection's transaction
rollback = "<C-F4>"         # normal mode: roll back the connection's transaction
toggle_auto_commit = ""     # normal mode: switch auto-commit on/off (off by default)
apply_edits = "<CR>"        # in the preview of edited cells: apply them
abort_edits = "q"           # in that preview: close it without applying (<Esc> too)

[history]
enabled = true
max_entries = 10000         # positive number of executions per connection

[results]
page_size = 500             # rows fetched at once (more load on scroll), max 10000
idle_close_secs = 60        # close a partly read result after this long without
                            # scrolling (frees database locks); 0 keeps it open
copy_format = "tsv"         # default copy format: tsv, csv or json (JSON Lines)
header = true               # default: column names as first line when copying/exporting

[editor]
cursor_animation = "smear"  # the cursor stretches along its path and settles; "none" jumps
bracketed_paste = true      # paste like a terminal: Ctrl+Shift+V / Shift+Insert / middle
                            # click (Linux), Cmd+V (macOS); false sends them to Neovim

[ui]
font_size = 11              # text size of the UI in points, 7.5 to 18; rows and controls follow
                            # (editor and result cells: see 'guifont' below)

# Theme overrides (colors otherwise come from your Neovim colorscheme).
# Tokens: bg, surface, fg, muted, border, accent, selection, error, warning_fg,
# warning_bg, menu, menu_selection, search_bg, search_fg, search_current_bg,
# search_current_fg.
[theme]
accent = "#c4a7e7"
```

The config is read at startup. A broken file does not stop the app: the defaults
are used and the problem is shown at the top of the window.

The gear at the top right of the window or `:QuerymoonSettings` opens a dialog for
the settings in `[ui]`, `[editor]` and `[history]`, and for `page_size` and
`idle_close_secs`. It writes only what you change to the file and keeps the comments and
layout of `[section]` tables. Inline tables and dotted keys may be laid out differently.
Reset removes a setting from the file, so it follows the default again. Restart
querymoon to apply changes. Edit the other settings in the file.

Environment variables:

| Variable | Effect |
|---|---|
| `QUERYMOON_WORKING_DIR` | Use another working directory for this run |
| `QUERYMOON_SECRETS` | `memory` skips the OS keychain and overrides both working directory settings with a fresh workspace. Its connections, SQL files and query history are deleted on exit. |
| `QUERYMOON_LOG` | Log filter, e.g. `debug` (default `info`) |

### Application log

Run `:QuerymoonLog` in Neovim or select the warning and error counts at the
right of the status bar. Either action opens the current log read-only and
clears the counts for this instance. Neovim uses the `log` filetype to
highlight timestamps and severity levels. Reopen it to see newer entries.
If Neovim fails to start, look for the log path in the startup error.
If the button cannot open the log, an alert above the status bar shows
the error and the file path when available.

Querymoon writes to stdout and to `$XDG_STATE_HOME/querymoon/` (normally
`~/.local/state/querymoon/`). Instances share `querymoon.YYYY-MM-DD.log`,
which rotates at local midnight. Each line shows local time, severity and
message, for example `22:14:52 WARN  Connection lost`. Querymoon keeps the
last seven daily files. `QUERYMOON_SECRETS=memory` gives the run its own
temporary log, deleted on exit.

## Connections

Connections live in the working directory, one folder per connection:

```
~/.local/share/querymoon/connections/
└── local-pg/
    ├── connection.toml
    └── sql/            # SQL files of this connection (shown in the tree)
```

Click **+** in the Connections pane to create a connection. **Test connection**
checks the current settings. Editing any field clears the test result. The
fields are locked while testing, saving or choosing a SQLite file.

You can also write the file by hand (changes are picked up immediately):

```toml
name = "Local Postgres"      # optional display name
engine = "postgres"
host = "localhost"
port = 5432
database = "app"             # defaults to the user name
user = "app"
ssl_mode = "prefer"          # disable | prefer | require
password = "keyring"         # "keyring" | "prompt" | "none" | { env = "PGPASSWORD" } | { command = [...] }
```

```toml
name = "Shop"                # MySQL 8.0+ or MariaDB 10.11+
engine = "mysql"
host = "localhost"
port = 3306
database = "shop"            # optional: the default database
user = "app"
ssl_mode = "prefer"          # disable | prefer | require
password = "prompt"          # "keyring" | "prompt" | "none" | { env = "MYSQL_PWD" } | { command = [...] }
```

```toml
engine = "sqlite"
path = "app.db"              # relative to the connection folder, ~/…, or absolute
```

Every engine also takes `unfiltered_writes`: what happens when you run an `UPDATE`
or `DELETE` without `WHERE`.

```toml
unfiltered_writes = "ask"    # ask (default) | allow | refuse
```

Passwords are never written to `connection.toml`: they go to the OS keychain
(macOS Keychain, Secret Service on Linux) or come from an environment variable,
so the working directory can be put under version control. With
`password = "prompt"` ("Ask (keep until restart)" in the dialog) querymoon asks
for the password when it first connects (also for a run started in Neovim) and
keeps it in memory until it quits, never storing it. The connection dialog takes
it too, so **Test** works and the first connect does not ask.
Background checks never ask: they start once the password is known. When the server
rejects a password from the keychain or a prompt, querymoon asks again (and, for
the keychain, updates the stored one). **Test** in the
connection dialog uses the stored password only while host, port, database and
user still match the saved connection (MySQL: host, port and user); after changing
one of them, type the password to test.

If you have a program that prints a short-lived token, choose **From command output**.
For example, if your script is named `get-db-token` and lives in the connection
directory, enter `./get-db-token` in **Command**. The equivalent TOML is
`password = { command = ["./get-db-token"] }`. querymoon runs the command without
a shell and keeps its output in memory as the password until the server rejects
it. Then the command runs again. Put all arguments in the `command` list.
A password table accepts exactly one key, `command` or `env`.

Approve the program and arguments before the first run in each app session.
Changing the server, `ssl_mode`, command or working directory requires fresh
approval. Only approve commands and directories you trust. You can cancel a slow login.
`:help querymoon-password-command` has the details.

Hover over a truncated error in the connection tree to read the full message.

The tree shows each connection's SQL files and, once connected, its schemas
(MySQL: its databases, all those the user may access), and per schema groups of
tables, views, functions, procedures and sequences (those the engine has: no
functions or procedures in SQLite, sequences only in PostgreSQL and MariaDB;
empty groups are left out). PostgreSQL materialized views are listed with the
views, with an icon of their own and marked *materialized*. Functions and
procedures show their arguments and a function its result type; sequences their
type (PostgreSQL). Each table has a **Columns**, an **Indexes**, a **Constraints**
and a **Triggers** folder (views only Columns; PostgreSQL materialized views
Columns and Indexes). A trigger shows when it fires (e.g. `before insert or
update`), and in PostgreSQL whether it fires once per statement or is disabled. An index shows its columns or
expressions and whether it is the primary key, unique (or backs a unique
constraint), its method when not `btree`, and the `WHERE` of a partial index
(SQLite shows `partial`). A constraint shows its kind and columns: the primary
key, foreign keys with the referenced table and columns and their `ON DELETE` /
`ON UPDATE` actions, unique and check constraints (with their condition) and
PostgreSQL exclusion constraints; NOT NULL shows on the column instead. Primary
key columns have a key icon, foreign key columns a link icon and `foreign key`
in their detail. SQLite does not name primary key, unique and foreign key
constraints, so the tree shows their kind instead. Right-click (or Shift+F10) a connection to connect,
disconnect, refresh, edit or delete it. Deleting keeps the SQL files.

For PostgreSQL the tree lists the **databases** of the server above the schemas;
the one in use is bold and marked *active*, and only it expands. Double-click
another database (or select it and press Enter, or **Switch to database** in its
context menu) to switch the connection to it: all its SQL files then run against
that database, completion follows, and the connection header above the editor
shows it. A running query is cancelled and open results are closed; an open
transaction is committed or rolled back first (you are asked). The switch lasts
until the app restarts or the connection is saved; `connection.toml` keeps its
`database`. A password typed for the server is not asked for again.

**Search** with the box above the tree (press `/` or Ctrl+F in the tree to get
there): it finds connections by name and, in connected connections, SQL files,
schemas, tables and views, also in schemas you have not expanded yet. Matching is
fuzzy and ignores case (`ordit` finds `order_items`). While you type, the tree
jumps to the first match from the selected row on, expanding its parents.
In the search box, Ctrl+N, Enter or F3 moves to the next match. Ctrl+P,
Shift+Enter or Shift+F3 moves to the previous one. Both directions wrap.
Escape clears the search and returns to the tree, ArrowDown returns without
clearing. Connections that are not connected are not searched beyond their names
(searching never connects). The status next to the box counts them.

**Switch panes** with Alt on Linux or Ctrl+Cmd on macOS. Hold the
modifier and press `H` for the connection tree, `J` from the editor for results,
or `K` from results for the editor. From the tree, `L` returns to the last
right-hand pane (initially the editor). `P` toggles between the last two panes.
Neovim splits stay together. Use Ctrl+W inside Neovim as usual.

In `[panes]`, use a letter with Ctrl, Alt or Cmd, optionally combined with
Shift (e.g. `previous = "Ctrl+Shift+B"`). Set a shortcut to `""` to disable it.
A key you assign replaces any default that uses it.
Search, cell editing, menus and dialogs keep their own keys.

**Panel shortcuts** work while the connection tree, result grid or EXPLAIN
tree has focus. Press `?` or click the **?** button in the header to see the
current view's shortcuts. Escape closes help and restores focus.

In the connection tree, use `j` and `k` to move down and up, `h` to collapse
or visit the parent, and `l` to expand or visit the first child. The arrow
keys do the same. Use `gg` and `G` for the first and last visible items,
Ctrl+D and Ctrl+U for half a page, Enter or `o` to activate, and `y` to copy
a SQL file or object name. Use the search box for names.

In the tree and editable grids, press `m`, Shift+F10 or the Menu key to open
the context menu at the cursor. Opening it keeps the grid selection.
Use **↑/↓** to cycle through actions, **Home/End** to jump to the first or
last action, or type the start of a label. **→** opens a submenu and **←**
returns to its parent. **Enter** or **Space** chooses an action. **Esc**
closes the menu.

The tree **remembers** what was expanded and selected across restarts, per
working directory (in `.querymoon/tree.json` there, which git ignores). Starting
the app never connects: under a connection, the tree comes back as you left it
once you connect it.

**Double-click a SQL file** to open it in Neovim; **New SQL file…** (context menu of
a connection or its SQL files) creates one and opens it. The file shown in Neovim
and its connection are highlighted in the tree, however you opened it.

The context menu of a SQL file also has **Rename…**, **Duplicate…** and
**Delete…**. A file open in Neovim follows a rename and keeps unsaved changes.
**Duplicate…** copies the saved file and opens the copy. **Delete…** asks first,
says if the file has unsaved changes, and deletes it permanently (not to the
trash); its buffer is closed.

The tree knows the usual **shortcuts** (Ctrl on Linux, Cmd on macOS), also listed
in its context menus:

| Key | On | Does |
|---|---|---|
| Ctrl/Cmd+C | SQL file | copies the file to the system clipboard (paste it in a file manager such as Thunar, Nautilus, Dolphin or Finder too) |
| Ctrl/Cmd+X | SQL file | cuts the file: pasting it moves it |
| Ctrl/Cmd+V | connection, its SQL files | pastes the `.sql` files on the clipboard into the connection, from the tree or a file manager |
| F2 | SQL file | renames it |
| Delete, Cmd+Backspace | SQL file | deletes it (after asking) |
| Ctrl/Cmd+C | database object | copies its name, quoted if needed |

Replacing the clipboard contents ends a cut, even if you copy the same file again.
A pasted file whose name is taken in the connection gets a new name you choose
(`<name>-copy.sql` is suggested); nothing is replaced. A moved file open in Neovim
follows, keeps unsaved changes and runs against its new connection.

**DDL**: the context menu of a table, view, function, procedure, sequence,
index, constraint or trigger has **Show DDL** (a read-only floating window in
Neovim; `q` or Escape closes it), **Copy DDL**, **Save DDL to new SQL file…**
and **Append DDL to SQL file ▸**, which lists the connection's SQL files. The
DDL is appended after a blank line; if the file is open in Neovim it goes into
the buffer (unsaved, `u` undoes it), else into the file. A table's DDL comes
with its indexes and triggers (PostgreSQL: also its constraints, owned
sequences, policies and comments). PostgreSQL's DDL is put together from the
catalog; owners, grants and tablespaces are left out. SQLite keeps constraints
in the table's statement, so they have none of their own.

## Neovim integration

Your normal Neovim config is loaded. Before it runs, the app sets
`vim.g.querymoon = true`, so you can configure things for querymoon only:

```lua
if vim.g.querymoon then
  vim.o.guifont = "JetBrains Mono:h12"   -- font and size in points
  vim.o.linespace = 2                    -- extra pixels between lines
end
```

- **Fonts:** taken from `guifont` (comma-separated fallbacks work). Without
  `guifont`, the editor uses JetBrains Mono (comes with the app) at 12 points.
  A `guifont` without a size gets 12 points too. The result
  table, messages and plans use the editor's font and size too. Nerd Font icons are found
  automatically among your installed fonts, even if `guifont` names a font
  without them. Neovim's built-in `guifont` list is cleared before your config
  runs, so `init.lua` sees an empty `guifont`. To extend that list, restore it
  first with `:set guifont&`, then append (`:set guifont+=...`).
- **Cursor:** shape and blinking follow `guicursor`, like other Neovim GUIs. A mode
  blinks only when its `blinkwait`, `blinkon` and `blinkoff` are all set and
  non-zero (Neovim's default blinks only in terminal mode), e.g.
  `vim.o.guicursor = "n-v-c:block,i-ci-ve:ver25,r-cr:hor20,a:blinkwait700-blinkoff400-blinkon250"`.
  The cursor stays solid while you type, is drawn as a hollow block while the
  editor is not focused, and does not blink when the system asks for reduced motion.
  When it moves (also into the command line) or changes shape, it smears: its
  leading edge moves first and the rest follows, settling within about 150 ms.
  Turn it off with `cursor_animation = "none"` in `[editor]`; it is also off when
  the system asks for reduced motion.
- **Files and windows** are Neovim's: buffers, splits, tabs and your plugins work as
  usual.
- **Mouse and IME:** clicks, drags and scrolling are forwarded when `mouse` is
  enabled (Neovim's default). Set `mousescroll` in Neovim to adjust the distance
  per wheel notch (three lines by default). Dead keys and input methods are supported.
- **Paste like in a terminal:** Ctrl+Shift+V or Shift+Insert (Linux) and Cmd+V
  (macOS) paste the clipboard; on Linux a middle click pastes the primary
  selection at the cursor. The text is sent as a paste (`nvim_paste`, like a
  terminal's bracketed paste), so it works in every mode, is undone in one step and
  is not auto-indented or run through mappings. With `bracketed_paste = false` in
  `[editor]` these keys and clicks go to Neovim instead, for your own mappings.
  Copying is Neovim's own (`"+y`, or `clipboard=unnamedplus`).
- **Welcome page:** the app starts on a short, read-only page that explains where
  SQL runs and lists your run keys. Opening a file (from the tree or with `:e`)
  replaces it; it is never saved. Start screens (snacks.nvim dashboard, alpha,
  dashboard-nvim, mini.starter) are closed on startup in favour of it. To start on
  an empty buffer instead (e.g. for your own start setup), set
  `vim.g.querymoon_welcome = false` in your Neovim config; a start buffer your
  config already filled is left alone either way.
- **Startup prompts:** if your config makes Neovim wait at a prompt while it
  starts (e.g. "-- More --" because it printed more lines than fit, or "Press
  ENTER"), the editor appears with that prompt; answer it as in a terminal and
  startup continues.
- **Quitting Neovim** (`:qa`) or a crash keeps the app open and offers a restart.
- **Closing the app** (window close, Cmd+Q) saves all modified files first (like
  `:wall`) and quits Neovim cleanly, so no swap files are left. If a buffer cannot
  be saved (no file name, read-only, write error), the app stays open, Neovim shows
  that buffer and the reason; save it (`:w {file}`) or discard it (`:bdelete!`,
  or `:qa!` for all) and close again. If Neovim waits at a prompt ("Press
  ENTER"), answer it first. A Neovim that does not answer within 5 seconds does
  not block closing; its unsaved changes stay in its swap files. On macOS, quitting
  from the Dock or logging out also saves first, but cannot keep the app open.
- **Colors** of the whole app follow your colorscheme (`Normal`, `NormalFloat`,
  `Comment`, `WinSeparator`, `Title`, `Visual`, `Pmenu`, `PmenuSel`,
  `DiagnosticError`, `DiagnosticWarn`, `'background'`) and change with
  `:colorscheme`. Single colors can be overridden in `[theme]`.
  Connection text fields and closed dropdowns share the same background (`bg`).

### Recommended plugins and settings

querymoon brings no editor UI of its own: completion menus, diagnostics display and
the statusline come from your Neovim setup. These work well with it:

- **Completion:** [blink.cmp](https://github.com/Saghen/blink.cmp) or
  [nvim-cmp](https://github.com/hrsh7th/nvim-cmp) with `cmp-nvim-lsp`; with neither,
  Neovim's built-in LSP completion works too. Make sure the LSP source is active
  for SQL buffers: configs that set a SQL-only source list (often
  `vim-dadbod-completion`) hide querymoon's completions.

  ```lua
  -- blink.cmp: keep LSP in the sources for sql
  require("blink.cmp").setup({
    sources = {
      default = { "lsp", "path", "snippets", "buffer" },
      -- per_filetype = { sql = { "lsp", "buffer" } },  -- if you set one, include "lsp"
    },
  })

  -- or built-in completion, without a plugin
  vim.api.nvim_create_autocmd("LspAttach", {
    callback = function(ev)
      vim.lsp.completion.enable(true, ev.data.client_id, ev.buf, { autotrigger = true })
    end,
  })
  ```

- **Diagnostics:** errors from runs and checks are shown however you configured
  diagnostics; full messages under the line read well for SQL errors:
  `vim.diagnostic.config({ virtual_lines = { current_line = true } })`.
- **Syntax highlighting:** the `sql` Tree-sitter parser
  (`:TSInstall sql` with [nvim-treesitter](https://github.com/nvim-treesitter/nvim-treesitter))
  highlights better than the built-in syntax file.
- **Statusline:** show the buffer's connection from `b:querymoon_connection`, e.g.
  with [lualine](https://github.com/nvim-lualine/lualine.nvim):
  `lualine_x = { function() return vim.b.querymoon_connection or "" end }`.

### The `querymoon` plugin and language server

The app ships a small Lua plugin (`require("querymoon")`) and a built-in SQL language
server named `querymoon`, which attaches to every buffer with filetype `sql`. A file's
connection follows from where it lives (`connections/<id>/sql/`); the plugin
stores it in `b:querymoon_connection`, e.g. for your statusline. Other SQL language
servers you configure keep working alongside.

```lua
if vim.g.querymoon then
  -- How files are opened from the tree: an Ex command (default "drop") or a function.
  require("querymoon").setup({ open = "tab drop" })
end
```

`:checkhealth querymoon` shows whether the plugin and the language server are attached.

### Diagnostics while typing

Shortly after you stop typing, the database checks each changed statement
without running it (PostgreSQL and MySQL prepare it, SQLite compiles it), so the checks
match your database exactly:

- syntax errors are **errors**,
- other problems (unknown table, column, function, …) are **warnings**: the
  statement may depend on earlier statements of the file that have not run yet.

They are regular Neovim diagnostics (`]d`, `[d`, `vim.diagnostic.config`). Opening
a SQL file connects in the background; if the connection fails, you are told once
and it is retried later.

### Completion, hover, go to definition

Completion knows the schema of the file's connection: keywords, schemas, tables and
views, columns (also through aliases, CTEs and subqueries, and in the column lists
of `INSERT INTO t (…)`, `CREATE INDEX … ON t (…)` and `REFERENCES t (…)`, and
after `ALTER TABLE t ALTER/DROP/RENAME COLUMN`) and functions; typing
`.` after a table alias or schema completes its members. Hover shows a table's or
column's type, keys, default and comment. Go to definition on a table name shows it
in the connection tree. These are standard LSP features, so your completion plugin
and keymaps (`K`, `gd`, …) work as usual.

The schema is loaded once per connection and reloaded after statements that change
it (`CREATE`, `ALTER`, `DROP`, …). For changes made elsewhere, use **Refresh** in
the connection's context menu.

### Formatting

`vim.lsp.buf.format()` formats the file, `gq{motion}` (e.g. `gqip`, or `gq` on a
selection) the statements it touches, and the code actions "Format statement" /
"Format selection" the statement under the cursor or the selected ones. Formatting
only ever changes whitespace: keywords keep their case, comments stay where they
are. Clauses start lines, lists with several items get one item per line,
`AND` / `OR` in conditions and subqueries are indented; lines are never wrapped at a
width. `SELECT`, `WITH`, `INSERT`, `UPDATE`, `DELETE` and `VALUES` statements are
laid out; others (`CREATE TABLE`, functions, ...) keep their inner layout.
Indentation follows the buffer's `shiftwidth` and `expandtab`.

`gq` formats SQL because Neovim points `formatexpr` at the language server; to
wrap text the built-in way (e.g. a long comment), use `gw`. If your config sets
up its own SQL formatter (e.g. conform.nvim with pg_format or sqlfluff), you can
leave it out in querymoon:

```lua
require("conform").setup({
  formatters_by_ft = {
    -- querymoon formats SQL itself
    sql = not vim.g.querymoon and { "pg_format" } or nil,
  },
})
```

### Default schema (PostgreSQL) and default database (MySQL)

Right-click a schema in the tree and choose **Use as default schema**: unqualified
names (`select * from orders`) then resolve there when running, checking and
completing. The default schema is shown bold; it is saved as `default_schema` in the
connection's `connection.toml`. A `SET search_path` in your own SQL takes over until
the connection is reopened. Changing the default while a transaction is open applies
it inside the transaction, and it stays in effect after a commit or rollback.

For MySQL the same is the **default database** (**Use as default database**): it is
the connection's `database` (also in the connection dialog), applied with `USE`. A
`USE` in your own SQL takes over until the default is changed again. MySQL cannot
leave a database, so clearing the default applies to running SQL only after the
connection is reopened. While the connection is open, a default it cannot apply (e.g. a
database that no longer exists, or a lost connection) is not saved.

MySQL statements are split at `;` outside strings, backtick names, comments and
the `BEGIN … END` bodies of procedures, functions, triggers and events. `DELIMITER`
is a command of the `mysql` client, not SQL: leave it out.

### Query history

In a connection's SQL file, run `:QuerymoonHistory` to see the latest execution
of each distinct statement, newest first. Use `:QuerymoonHistory!` to see every
execution. Choose an entry to insert its original SQL at the cursor. It stays
editable and only runs when you run it. Undo once to remove it.

If the snacks.nvim picker is enabled, Querymoon opens it directly with a SQL
preview. Otherwise it uses `vim.ui.select` with kind `querymoon_history`.
Each entry includes the timestamp, outcome and full SQL, so you can search
across lines in pickers that support search. Snacks and pickers that support
`preview_item` can show the formatted source,
execution count, duration through the first page, row count when known, source
file and database context. Set `history` under `[keymaps]` or map
`<Plug>(querymoon-history)` in Neovim.

**SQL can contain sensitive data.** Querymoon saves SQL in plain text in
`$XDG_STATE_HOME/querymoon/history.sqlite` (normally
`~/.local/state/querymoon/history.sqlite`). It records successful, failed and
cancelled statements, including those in selections and files. Result data
is never saved. The default limit is 10,000 executions per working directory
and connection. Use `:QuerymoonHistoryClear` and confirm to clear just that
connection. To stop recording, set `enabled = false` under `[history]` and
restart. Clear first if you also want to remove existing entries.

### Execution plans

Use **Ctrl+F5** (`:QuerymoonExplain`) for an estimated plan of the statement
under the cursor or one selected statement. This can include writes where the
engine supports planning them. Running a handwritten EXPLAIN still shows rows.

**Ctrl+Shift+F5** (`:QuerymoonExplainAnalyze`) **executes the query** to measure
actual work. Use trusted read-only SELECTs, optionally with WITH. Both commands
are also LSP code actions and have `<Plug>(querymoon-explain)` and
`<Plug>(querymoon-explain-analyze)` mappings. Cancel as for a normal run.

- PostgreSQL returns JSON, including buffer counters with Analyze.
- MySQL returns JSON estimates and TREE measurements from 8.0.18.
- MariaDB uses JSON for both modes.
- SQLite shows the operations from EXPLAIN QUERY PLAN. Analyze is unavailable.

A plan replaces the result in that buffer and closes its partially read cursor.
You can keep paging through results in other buffers on the same connection.
Plans use a fresh session with configured defaults, so temporary tables, local
settings and uncommitted changes are invisible. Analyze uses a read-only
transaction. Functions may still have external effects. The commands reject
ambiguous input, including embedded semicolons and executable comments.
Analyze also rejects backslashes, writes inside CTEs, INTO and locking clauses.
On MySQL the Analyze code action is offered until a connection shows that the
server is older than 8.0.18.

Click the **Execution Plan** tree or Tab to it. Use `j/k` or ↑/↓ to move,
`h/l` or ←/→ to fold, unfold or visit a parent or child, Enter or `o` to toggle,
Ctrl+D and Ctrl+U to move half a page,
`gg/G` for first/last and `zM/zR` to fold/unfold all. Use `y` to copy the
selected operation's details, `r` for raw output and **Copy plan** for the
complete response. None of these actions repeats the query.

Rows and times are per loop. Highlights mark large row estimate errors and
the largest estimated local contribution to time or cost, accounting for
child work where measured. Cost is in optimizer units. Missing metrics show
as a dash, and columns without any measurements are hidden.

### Running SQL

In a SQL file that belongs to a connection (one under `connections/<id>/sql/`,
opened from the tree or created with **New SQL file…** on a connection):

| Keys (default) | Command | Runs |
|---|---|---|
| `<C-CR>` | `:QuerymoonRun` | the statement under the cursor |
| `<C-CR>` in visual mode | `:'<,'>QuerymoonRun` | the selection (may hold several statements; characterwise too); the command with another range (`:2,5`, `:%`) runs exactly those lines |
| `<C-S-CR>` | `:QuerymoonRunFile` | the whole file |
| `<C-F2>` | `:QuerymoonCancel` | cancels the running query |
| `<C-F3>` | `:QuerymoonCommit` | commits the connection's transaction |
| `<C-F4>` | `:QuerymoonRollback` | rolls back the connection's transaction |
| (none) | `:QuerymoonAutoCommit` | switches auto-commit on or off |

The same actions are code actions (`vim.lsp.buf.code_action()`: "Run statement",
"Run selection", "Run file"), and `<Plug>(querymoon-run-statement)`,
`<Plug>(querymoon-run-selection)`, `<Plug>(querymoon-run-file)`, `<Plug>(querymoon-cancel)`,
`<Plug>(querymoon-commit)`, `<Plug>(querymoon-rollback)`, `<Plug>(querymoon-auto-commit)` are
there for your own mappings (turn the defaults off in `[keymaps]`).

Running anywhere else (a buffer without a file, a file outside a connection's
`sql/` folder) runs nothing and shows a message saying so.

- **`UPDATE` or `DELETE` without `WHERE`** asks first: a window in Neovim lists the
  statements and the connection. `y` runs, `q` or `<Esc>` cancels the whole run
  (Enter does nothing, so it cannot confirm by accident). `<Space>` checks
  **Remember for this session**: that connection then stops asking until you
  disconnect, switch its database, change its settings or quit. To run on purpose
  without being asked, write `WHERE true`. Set `unfiltered_writes` in
  `connection.toml` or the connection dialog to always allow or refuse them. This
  guards against slips only: writes inside functions, procedures or dynamic SQL
  are not seen, and `TRUNCATE` and `DROP` run as usual.
- **Results** appear in the result panel, one tab per statement. Results belong to
  the file they were run from: switching buffers switches the panel. Large results
  load page by page while you scroll.
- **Messages** collects database output for the run, including notices before a
  failure or cancellation. The tab opens on the first message if there are no
  results yet. When rows arrive, the grid takes over unless you selected
  Messages yourself. The tab keeps the latest 500 messages and follows new
  output until you scroll up. Scroll to the bottom to resume following.
  PostgreSQL streams notices with their details and hints during execution.
  MySQL and MariaDB report information and warnings when the result ends.
  Warnings and server errors trigger `SHOW WARNINGS`, which can change what a subsequent
  `ROW_COUNT()` or `FOUND_ROWS()` reports. SQLite has no message stream.
- **Sorting:** click a column header (ascending → descending → off). The statement
  runs again on the database as `select * from (<statement>) order by <column>`,
  so the whole result is sorted. You can sort while a page is loading. Pages from
  the previous run are discarded once the sorted result appears. Statements that change
  data (`insert`/`update`/`delete ... returning`, data-modifying `with`) are not
  run again, so their results cannot be sorted or exported; copy the rows instead.
- **PostgreSQL `COPY`:** `COPY ... FROM STDIN` and `COPY ... TO STDOUT` (and
  `psql`'s `\copy`) are not supported and are refused before they run; use
  `COPY ... FROM/TO '<file>'` with a file on the database server.
- **In the grid** (click it or Tab to it): `h` `j` `k` `l` / arrows move a cell
  cursor, `0` `$` first/last column, `gg` `G` first/last row, `Ctrl-d` `Ctrl-u`
  half a page, `Enter` or `o` (or a double-click) opens the row details. Drag a
  header to reorder columns, drag its right edge to resize.
- **Editing cells:** results of a query on one table that include its primary
  key (SQLite: or its `rowid`) can be edited; the toolbar says "Editable", or
  "Read-only" with the reason as tooltip. `i` edits the cell (cursor at the
  end), a double-click too with the text selected so typing replaces it
  (`Enter` or `Tab` keeps the value, `Shift-Enter` adds a line, `Esc` cancels),
  `x` sets it to `NULL`, `u` undoes its change; the same from the right-click
  menu. Changed cells are highlighted. **Save** shows the `UPDATE` statements in
  a floating window in Neovim: `<CR>` applies them, `q` or `<Esc>` closes it
  without applying (`:QuerymoonApplyEdits`, `:QuerymoonAbortEdits`); **Cancel**
  undoes all changes. If the language server stops during review, closing the
  preview or trying to apply keeps your changes editable in the grid. Try
  **Save** again once the server is running.
  A row matches only if it still has the values you loaded:
  if someone changed it meanwhile, nothing is saved and the row is marked. With
  auto-commit on the changes commit together; with a transaction open they become
  part of it. After saving, the statement runs again; if that fails, the
  panel says that the rows are outdated and whether the changes are committed (on
  PostgreSQL a failed query also fails an open transaction). Key and binary
  columns, and values cut for the grid, are not edited; neither are results that
  read their table more than once (self-joins) or combine queries (`UNION`, …).
- Hover over a result row or execution plan node to highlight it across all
  columns without changing the selection.
- Row numbers stay visible at the left edge while you scroll across results.
  Drag the right edge of the row-number header to resize the column. Its
  width is capped at half the pane so data columns stay visible.
- **Copy:** click a cell. To select a rectangle, drag between corners or click
  one corner and Shift-click the other. Click row numbers to select rows
  (Shift extends, Ctrl toggles) or use `Shift-J`/`Shift-K` from the cursor.
  Ctrl-click headers to select columns. Copy with `y`, `Ctrl+C` or the toolbar's
  Copy button. Ranges, rows and columns use the
  toolbar's format (TSV pastes into spreadsheets; CSV; JSON Lines) with or without a
  header row; a single cell copies just its value. The choice is remembered
  (`~/.local/state/querymoon/state.toml`); the defaults are in `[results]`. Copy
  uses the values the grid shows, which are cut after 10 000 characters (binary
  after 5 000 bytes) and end in `…`; export them to get them in full.
- **Export:** the toolbar's CSV / TSV / JSON buttons ask for a file, run the
  statement again (read-only, in the current sort order) and stream all rows into
  it (results of any size, values never cut; progress and Cancel in the toolbar).
  The file is replaced only after a successful export. The new file has
  owner-only permissions by default. JSON Lines writes one compact object per row.
- **Errors** are shown in the panel and as a diagnostic on the failing statement,
  at the position the database reports. It stays until you edit that statement or
  run again.
- **Progress** is reported through LSP progress (e.g. `vim.lsp.status()` in your
  statusline); the panel's toolbar has a Cancel button.
- **Signs:** each statement of the latest run shows its state in the sign
  column, on its first line: queued, running (a spinner), done, failed, or
  skipped (cancelled, or not reached after a failure). They stay until the
  file runs again; editing a statement removes its sign. With a Nerd Font
  installed they are its icons, otherwise `○ ⠋ ✓ ✗ ⊘`. Your own, or none:

  ```lua
  require("querymoon").setup({
    signs = {
      queued = "·", running = { "◐", "◓", "◑", "◒" }, ok = "✔", failed = "✘", skipped = "–",
      priority = 20, -- against other signs on the line (diagnostics: 10)
    },
  })
  require("querymoon").setup({ signs = false }) -- no signs
  ```

  Colors: highlight groups `QuerymoonSignQueued`, `QuerymoonSignRunning`,
  `QuerymoonSignOk`, `QuerymoonSignFailed`, `QuerymoonSignSkipped` (linked to
  `Comment` and `DiagnosticSign*`). With `signcolumn=no` no signs show.
- **Transactions:** each connection keeps one session for running SQL, shared by
  its files, so they share one transaction. The strip above the editor shows the
  current file's connection with an **Auto-commit** checkbox, "Transaction open"
  (or "Transaction failed": PostgreSQL refuses everything until you roll back;
  in MySQL an error leaves the transaction open, and DDL commits it),
  and **Commit** / **Rollback**; for other buffers it shows "No connection" (it
  keeps its height, so switching buffers never resizes the editor). Auto-commit is on for every new session: each
  statement commits on its own unless your SQL starts a transaction (`BEGIN` …).
  With auto-commit off, a run opens a transaction, which stays open until you
  commit or roll back (strip, keys/commands above, or SQL). The state shown is the
  one the database reports. If the connection to the server is lost while a
  transaction is open, the server rolls it back: the strip shows "Transaction
  lost", and Commit and runs are refused until you roll back (strip, keys/commands,
  or a run of just `ROLLBACK`). If the connection is lost while a commit is on
  its way, the server may or may not have committed: the error says so, and you
  should check the data. Disconnecting,
  editing or deleting a connection, or quitting the app while a transaction is
  open asks whether to commit, roll back or cancel.
- **Paging** reads the query's result as it comes: nothing is added to your SQL,
  and pages never overlap or skip rows. A partly read result keeps its query open
  (in PostgreSQL: its snapshot and read locks; in MySQL a closed result's query is
  stopped with `KILL QUERY`) until you scroll to the end, run
  another statement on that connection, or leave it for a minute
  (`idle_close_secs`). The loaded rows stay visible after that. Statements that
  change data (`INSERT`/`UPDATE`/`DELETE`/`MERGE` … `RETURNING`, also MariaDB's) are never left
  open: they run to the end and commit at once; at most 10 000 of their returned
  rows are kept, the status line says how many more there were.

## License

[Apache-2.0](LICENSE). The licenses of the bundled third-party software are in
`THIRD-PARTY-NOTICES.txt`: `/usr/share/doc/querymoon/` on Linux,
`querymoon.app/Contents/Resources/` on macOS.

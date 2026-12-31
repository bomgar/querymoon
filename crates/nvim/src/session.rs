//! Spawning an embedded Neovim and attaching to it as a UI.

use nvim_rs::compat::tokio::Compat;
use nvim_rs::create::tokio as create;
use nvim_rs::error::LoopError;
use nvim_rs::{Handler, Neovim, UiAttachOptions, Value};
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

/// Writer half of the RPC connection to an embedded Neovim.
pub type Writer = Compat<ChildStdin>;
/// RPC handle to an embedded Neovim.
pub type Nvim = Neovim<Writer>;

/// Ex command run via `--cmd`, i.e. before the user's config is sourced, so the
/// config can branch on `vim.g.querymoon`.
pub const SET_FLAG_CMD: &str = "lua vim.g.querymoon = true";

/// Ex command run via `--cmd`: prepends the app's runtime directory (from the
/// `QUERYMOON_RUNTIME` environment variable) so user config can `require("querymoon")`.
pub const RUNTIME_PATH_CMD: &str =
    "lua if vim.env.QUERYMOON_RUNTIME then vim.opt.rtp:prepend(vim.env.QUERYMOON_RUNTIME) end";

/// Ex command run via `--cmd`: clears Neovim's built-in `guifont` list, which the UI
/// cannot tell from the user's choice, so the bundled font applies (ADR 0037). A value
/// set in the user's config comes later and wins.
pub const CLEAR_GUIFONT_CMD: &str = "set guifont=";

/// Environment variable naming the app's runtime directory.
pub const RUNTIME_ENV: &str = "QUERYMOON_RUNTIME";

const ATTACH_LUA: &str = r#"
local socket, working_dir, channel, keymaps, nerd_font = ...
local rt = vim.env.QUERYMOON_RUNTIME
if rt and not vim.tbl_contains(vim.opt.rtp:get(), rt) then
  vim.opt.rtp:prepend(rt) -- a plugin manager may have reset runtimepath
end
require("querymoon")._attach({
  socket = socket,
  working_dir = working_dir,
  channel = channel,
  keymaps = keymaps,
  nerd_font = nerd_font,
})
"#;

/// How to launch Neovim.
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub nvim: PathBuf,
    /// Working directory of the Neovim process.
    pub cwd: PathBuf,
    /// Initial grid size in cells.
    pub width: u16,
    pub height: u16,
    /// Extra environment variables (e.g. to isolate tests from the user's config).
    pub env: Vec<(OsString, OsString)>,
}

/// Builds the command that starts Neovim in embedded mode.
#[must_use]
pub fn command(opts: &LaunchOptions) -> Command {
    let mut cmd = Command::new(&opts.nvim);
    cmd.arg("--embed")
        .arg("--cmd")
        .arg(SET_FLAG_CMD)
        .arg("--cmd")
        .arg(RUNTIME_PATH_CMD)
        .arg("--cmd")
        .arg(CLEAR_GUIFONT_CMD)
        .current_dir(&opts.cwd)
        .envs(opts.env.iter().map(|(k, v)| (k, v)))
        .kill_on_drop(true);
    cmd
}

/// UI capabilities we request from Neovim.
#[must_use]
pub fn ui_options() -> UiAttachOptions {
    let mut options = UiAttachOptions::new();
    options.set_rgb(true).set_linegrid_external(true);
    options
}

/// Starting Neovim failed.
#[derive(Debug)]
pub enum StartError {
    Spawn(std::io::Error),
    Attach(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(err) => write!(f, "cannot start nvim: {err}"),
            Self::Attach(err) => write!(f, "cannot attach to nvim as a UI: {err}"),
        }
    }
}

impl std::error::Error for StartError {}

/// A handler that ignores everything Neovim sends; useful until redraw handling
/// exists and in tests.
#[derive(Debug, Clone, Default)]
pub struct IgnoreNotifications;

impl Handler for IgnoreNotifications {
    type Writer = Writer;
}

/// A running, UI-attached Neovim.
pub struct Session {
    pub nvim: Nvim,
    pid: Option<u32>,
    io: JoinHandle<Result<(), Box<LoopError>>>,
    /// Dropping (or sending) asks the process task to kill Neovim.
    kill: Option<oneshot::Sender<()>>,
    exit: watch::Receiver<Option<ExitInfo>>,
}

/// How the Neovim process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ExitInfo {
    fn from_status(status: std::process::ExitStatus) -> Self {
        use std::os::unix::process::ExitStatusExt;
        Self {
            code: status.code(),
            signal: status.signal(),
        }
    }

    /// A normal exit with status 0 (e.g. `:qa`).
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.code == Some(0)
    }

    /// Human-readable description, e.g. "exited with code 1".
    #[must_use]
    pub fn describe(&self) -> String {
        match (self.code, self.signal) {
            (Some(0), _) => "exited normally".to_owned(),
            (Some(code), _) => format!("exited with code {code}"),
            (None, Some(signal)) => format!("was killed by signal {signal}"),
            (None, None) => "ended for an unknown reason".to_owned(),
        }
    }
}

/// Owns the child process: waits for it to end (reporting via `exit`) or kills it
/// when asked to (or when the [`Session`] is dropped).
fn watch_process(
    mut child: Child,
    kill: oneshot::Receiver<()>,
    exit: watch::Sender<Option<ExitInfo>>,
) {
    tokio::spawn(async move {
        let status = tokio::select! {
            status = child.wait() => status,
            _ = kill => {
                let _ = child.start_kill();
                child.wait().await
            }
        };
        let info = status.map_or(
            ExitInfo {
                code: None,
                signal: None,
            },
            ExitInfo::from_status,
        );
        let _ = exit.send(Some(info));
    });
}

/// What we read back from Neovim after attaching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub version: String,
    pub cwd: PathBuf,
    /// Value of `vim.g.querymoon` as Neovim sees it.
    pub querymoon_flag: bool,
}

const INFO_LUA: &str = r#"
local v = vim.version()
return { string.format("%d.%d.%d", v.major, v.minor, v.patch), vim.fn.getcwd(), vim.g.querymoon == true }
"#;

/// How long a startup request ([`Session::info`], [`Session::attach_plugin`]) may
/// go unanswered while Neovim is not waiting at a prompt (a broken user config
/// can block Neovim); see [`await_past_prompts`].
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);

/// How often [`await_past_prompts`] checks whether Neovim waits at a prompt.
pub const PROMPT_POLL: Duration = Duration::from_millis(200);

/// Interprets the result of [`INFO_LUA`].
///
/// # Errors
///
/// Describes the unexpected shape of `value`.
pub fn parse_info(value: &Value) -> Result<Info, String> {
    let unexpected = || format!("unexpected info from nvim: {value}");
    let items = value.as_array().ok_or_else(unexpected)?;
    match items.as_slice() {
        [version, cwd, flag] => Ok(Info {
            version: version.as_str().ok_or_else(unexpected)?.to_owned(),
            cwd: PathBuf::from(cwd.as_str().ok_or_else(unexpected)?),
            querymoon_flag: flag.as_bool().ok_or_else(unexpected)?,
        }),
        _ => Err(unexpected()),
    }
}

/// Reads version, cwd and the `vim.g.querymoon` flag from Neovim. Answered
/// once startup (the user's config) is done; no timeout of its own, see
/// [`await_past_prompts`].
///
/// # Errors
///
/// Describes an RPC failure or unexpected answer.
pub async fn info(nvim: &Nvim) -> Result<Info, String> {
    let value = nvim
        .exec_lua(INFO_LUA, vec![])
        .await
        .map_err(|err| err.to_string())?;
    parse_info(&value)
}

async fn rpc_channel(nvim: &Nvim) -> Result<i64, String> {
    nvim.get_api_info()
        .await
        .map_err(|e| e.to_string())?
        .first()
        .and_then(Value::as_i64)
        .ok_or_else(|| "nvim did not report its channel id".to_owned())
}

/// Install the commands even if the embedded language server and Lua plugin
/// are unavailable.
///
/// # Errors
/// If Neovim does not accept the commands.
pub async fn install_app_commands(nvim: &Nvim) -> Result<(), String> {
    let channel = rpc_channel(nvim).await?;
    nvim.exec_lua(
        r#"
local channel = ...
vim.api.nvim_create_user_command("QuerymoonLog", function()
  vim.rpcnotify(channel, "querymoon", {event = "open_log"})
end, { desc = "Open the querymoon log" })
vim.api.nvim_create_user_command("QuerymoonSettings", function()
  vim.rpcnotify(channel, "querymoon", {event = "open_settings"})
end, { desc = "Edit querymoon's settings" })
"#,
        vec![channel.into()],
    )
    .await
    .map_err(|err| err.to_string())?;
    Ok(())
}

/// Show a fresh read-only snapshot. A scratch buffer avoids swap files,
/// modelines and file-change prompts from other running instances.
///
/// # Errors
/// If reading or displaying the log fails.
pub async fn open_log(nvim: &Nvim, path: &std::path::Path) -> Result<(), String> {
    nvim.exec_lua(
        r#"
local path = ...
if vim.fn.filereadable(path) ~= 1 then error("Cannot read " .. path) end
local lines = vim.fn.readfile(path)
local name = "querymoon-log://" .. path
local buf = vim.g.querymoon_log_buffer
if not buf or not vim.api.nvim_buf_is_valid(buf) or vim.api.nvim_buf_get_name(buf) ~= name
    or vim.bo[buf].buftype ~= "nofile" then
  buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_name(buf, name)
  vim.bo[buf].bufhidden = "wipe"
  vim.g.querymoon_log_buffer = buf
end
local bo = vim.bo[buf]
bo.readonly = false
bo.modifiable = true
vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
bo.readonly = true
bo.modifiable = false
vim.cmd("hide buffer " .. buf)
if bo.filetype == "" then bo.filetype = "log" end
vim.api.nvim_win_set_cursor(0, { math.max(1, #lines), 0 })
"#,
        vec![path.display().to_string().into()],
    )
    .await
    .map_err(|err| err.to_string())?;
    Ok(())
}

/// Activates the `querymoon` plugin: language server socket, working directory,
/// the channel to report events on, and the buffer-local mappings for SQL
/// buffers as (action, keys) pairs, and whether a Nerd Font is installed
/// (default glyphs of the run signs). Requires the runtime directory in
/// `QUERYMOON_RUNTIME`.
///
/// # Errors
///
/// The RPC calls fail or the plugin cannot be loaded.
pub async fn attach_plugin(
    nvim: &Nvim,
    socket: &std::path::Path,
    working_dir: &std::path::Path,
    keymaps: &[(String, String)],
    nerd_font: bool,
) -> Result<(), String> {
    let channel = rpc_channel(nvim).await?;
    nvim.exec_lua(
        ATTACH_LUA,
        vec![
            Value::from(socket.display().to_string()),
            Value::from(working_dir.display().to_string()),
            Value::from(channel),
            Value::Map(
                keymaps
                    .iter()
                    .map(|(action, keys)| {
                        (Value::from(action.as_str()), Value::from(keys.as_str()))
                    })
                    .collect(),
            ),
            Value::from(nerd_font),
        ],
    )
    .await
    .map(drop)
    .map_err(|e| format!("cannot load the querymoon plugin: {e}"))
}

/// Lua for [`open_file`]: the plugin must be loaded (an error otherwise), the open
/// itself runs scheduled, after the request has returned.
pub const OPEN_LUA: &str = "local querymoon = require('querymoon') \
     local path = ... \
     vim.schedule(function() querymoon.open(path) end)";

/// Opens a file with the plugin's configured open command (default `:drop`).
///
/// The open runs after this request has been answered, so a prompt it raises
/// (e.g. E325 for an existing swap file) is shown in the editor and answered there
/// instead of blocking the request; its errors are reported inside Neovim.
///
/// # Errors
///
/// The RPC call fails or the plugin is not loaded.
pub async fn open_file(nvim: &Nvim, path: &std::path::Path) -> Result<(), String> {
    nvim.exec_lua(OPEN_LUA, vec![Value::from(path.display().to_string())])
        .await
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Lua for [`file_renamed`] and [`file_deleted`]: like [`OPEN_LUA`], scheduled, so
/// a prompt does not block the request; errors are reported inside Neovim.
pub const FILE_CHANGE_LUA: &str = "local querymoon = require('querymoon') \
     local args = { ... } \
     vim.schedule(function() querymoon._file_change(unpack(args)) end)";

async fn file_change(nvim: &Nvim, change: &str, paths: &[&std::path::Path]) -> Result<(), String> {
    let mut args = vec![Value::from(change)];
    args.extend(paths.iter().map(|p| Value::from(p.display().to_string())));
    nvim.exec_lua(FILE_CHANGE_LUA, args)
        .await
        .map(drop)
        .map_err(|e| e.to_string())
}

/// The buffer of a file renamed on disk takes the new name, keeping unsaved
/// changes (see the plugin's `file_renamed`).
///
/// # Errors
///
/// The RPC call fails or the plugin is not loaded.
pub async fn file_renamed(
    nvim: &Nvim,
    old: &std::path::Path,
    new: &std::path::Path,
) -> Result<(), String> {
    file_change(nvim, "file_renamed", &[old, new]).await
}

/// The buffer of a file deleted on disk is wiped, unsaved changes included
/// (see the plugin's `file_deleted`).
///
/// # Errors
///
/// The RPC call fails or the plugin is not loaded.
pub async fn file_deleted(nvim: &Nvim, path: &std::path::Path) -> Result<(), String> {
    file_change(nvim, "file_deleted", &[path]).await
}

/// Whether a file is open in Neovim with unsaved changes.
///
/// # Errors
///
/// The RPC call fails or the plugin is not loaded.
pub async fn file_modified(nvim: &Nvim, path: &std::path::Path) -> Result<bool, String> {
    nvim.exec_lua(
        "return require('querymoon').file_modified(...)",
        vec![Value::from(path.display().to_string())],
    )
    .await
    .map(|v| v.as_bool() == Some(true))
    .map_err(|e| e.to_string())
}

/// Shows a preview of edited result cells (see the plugin's `preview_edits`);
/// scheduled, like [`OPEN_LUA`], so a pending prompt does not block the request.
pub const PREVIEW_EDITS_LUA: &str = "local querymoon = require('querymoon') \
     local id, title, lines = ... \
     vim.schedule(function() querymoon.preview_edits(id, title, lines) end)";

/// Shows statements that save edited result cells in a floating window, with
/// keys to apply or abort them (through the language server, by `id`).
///
/// # Errors
///
/// The RPC call fails or the plugin is not loaded.
pub async fn preview_edits(
    nvim: &Nvim,
    id: u64,
    title: &str,
    lines: &[String],
) -> Result<(), String> {
    nvim.exec_lua(
        PREVIEW_EDITS_LUA,
        vec![
            Value::from(id),
            Value::from(title),
            Value::Array(lines.iter().map(|l| Value::from(l.as_str())).collect()),
        ],
    )
    .await
    .map(drop)
    .map_err(|e| e.to_string())
}

/// Closes the preview of the edits with this `id` without answering (the app
/// dropped them), also one that is yet to open; a newer one stays.
///
/// # Errors
///
/// The RPC call fails or the plugin is not loaded.
pub async fn close_edit_preview(nvim: &Nvim, id: u64) -> Result<(), String> {
    nvim.exec_lua(
        "require('querymoon')._close_preview(...)",
        vec![Value::from(id)],
    )
    .await
    .map(drop)
    .map_err(|e| e.to_string())
}

/// Lua for [`show_sql`]: scheduled, like [`OPEN_LUA`], so a pending prompt
/// does not block the request.
pub const SHOW_SQL_LUA: &str = "local querymoon = require('querymoon') \
     local title, lines = ... \
     vim.schedule(function() querymoon.show_sql(title, lines) end)";

/// Shows SQL to read in a floating window titled `title` (see the plugin's
/// `show_sql`).
///
/// # Errors
///
/// The RPC call fails or the plugin is not loaded.
pub async fn show_sql(nvim: &Nvim, title: &str, lines: &[String]) -> Result<(), String> {
    nvim.exec_lua(
        SHOW_SQL_LUA,
        vec![
            Value::from(title),
            Value::Array(lines.iter().map(|l| Value::from(l.as_str())).collect()),
        ],
    )
    .await
    .map(drop)
    .map_err(|e| e.to_string())
}

/// Appends `lines` to the loaded buffer of the file `path`, after a blank line
/// (see the plugin's `append_to_file`). `false` when the file has no loaded
/// buffer.
///
/// # Errors
///
/// The RPC call fails (e.g. the buffer is not modifiable) or the plugin is
/// not loaded.
pub async fn append_to_file(
    nvim: &Nvim,
    path: &std::path::Path,
    lines: &[String],
) -> Result<bool, String> {
    nvim.exec_lua(
        "return require('querymoon').append_to_file(...)",
        vec![
            Value::from(path.display().to_string()),
            Value::Array(lines.iter().map(|l| Value::from(l.as_str())).collect()),
        ],
    )
    .await
    .map(|v| v.as_bool() == Some(true))
    .map_err(|e| e.to_string())
}

/// How long saving and quitting may take before the app gives up on Neovim.
pub const SAVE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the quick "is Neovim waiting at a prompt?" check may take.
const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

/// Source of the `querymoon.save` module, run over RPC so saving also works
/// when the plugin's runtime directory is missing.
pub const SAVE_LUA: &str = include_str!("../runtime/lua/querymoon/save.lua");

const SAVE_AND_QUIT_LUA: &str = r#"
local source = ...
local save = assert(load(source, "=querymoon/save.lua"))()
return save.save_and_quit()
"#;

/// A buffer Neovim could not save before quitting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedBuffer {
    /// File name relative to Neovim's cwd, or `[No Name] (buffer N)`.
    pub name: String,
    pub reason: String,
}

/// What happened when the app asked Neovim to save everything and quit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuitOutcome {
    /// There was no running Neovim.
    NotRunning,
    /// Everything was saved and Neovim exited.
    Quit(ExitInfo),
    /// Neovim answered that some buffers could not be saved; it keeps running
    /// and shows why.
    Unsaved(Vec<UnsavedBuffer>),
    /// Neovim answered with an error (e.g. a broken plugin); it keeps running.
    Refused(String),
    /// Neovim is waiting for the user at a prompt (e.g. "Press ENTER").
    Prompt,
    /// Neovim did not answer in time or the connection failed.
    NoAnswer(String),
}

impl QuitOutcome {
    /// Whether the app may close now. Never when Neovim answered that changes
    /// would be lost or is waiting for the user; a Neovim that does not answer at
    /// all must not keep the app open forever (its swap files keep the changes).
    #[must_use]
    pub fn may_close(&self) -> bool {
        match self {
            Self::NotRunning | Self::Quit(_) | Self::NoAnswer(_) => true,
            Self::Unsaved(_) | Self::Refused(_) | Self::Prompt => false,
        }
    }

    /// One line for the log.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::NotRunning => "neovim was not running".to_owned(),
            Self::Quit(info) => format!("all buffers saved, neovim {}", info.describe()),
            Self::Unsaved(buffers) => {
                let list: Vec<_> = buffers
                    .iter()
                    .map(|b| format!("{} ({})", b.name, b.reason))
                    .collect();
                format!("unsaved changes: {}", list.join(", "))
            }
            Self::Refused(message) => format!("neovim could not save: {message}"),
            Self::Prompt => "neovim is waiting at a prompt".to_owned(),
            Self::NoAnswer(reason) => format!("neovim did not answer: {reason}"),
        }
    }
}

/// Interprets the answer of `save_and_quit()`: a list of `{ name, reason }`.
///
/// # Errors
///
/// Describes the unexpected shape of `value`.
pub fn parse_unsaved(value: &Value) -> Result<Vec<UnsavedBuffer>, String> {
    let unexpected = || format!("unexpected save answer from nvim: {value}");
    // An empty Lua table arrives as an empty map or array.
    if value.as_map().is_some_and(Vec::is_empty) {
        return Ok(Vec::new());
    }
    let field = |entry: &Value, key: &str| {
        entry
            .as_map()
            .and_then(|map| map.iter().find(|(k, _)| k.as_str() == Some(key)))
            .and_then(|(_, v)| v.as_str())
            .map(str::to_owned)
    };
    value
        .as_array()
        .ok_or_else(unexpected)?
        .iter()
        .map(|entry| {
            Ok(UnsavedBuffer {
                name: field(entry, "name").ok_or_else(unexpected)?,
                reason: field(entry, "reason").ok_or_else(unexpected)?,
            })
        })
        .collect()
}

/// Whether an `nvim_get_mode()` answer says Neovim waits for the user at a
/// prompt: a blocking one, or a "Press ENTER" / "-- More --" / confirm prompt
/// (modes `r`, `rm`, `r?`).
#[must_use]
pub fn is_at_prompt(mode: &[(Value, Value)]) -> bool {
    mode.iter().any(|(k, v)| match k.as_str() {
        Some("blocking") => v.as_bool() == Some(true),
        Some("mode") => v.as_str().is_some_and(|m| m.starts_with('r')),
        _ => false,
    })
}

/// Awaits `request`, a call Neovim answers only once it is not busy, e.g. at
/// startup while the user's config runs.
///
/// Neovim does not answer such a call while it waits at a prompt (a
/// "-- More --" or "Press ENTER" prompt from the user's config, a `confirm()`),
/// so this checks every [`PROMPT_POLL`] whether it does and calls `on_prompt`
/// each time: the caller shows the editor so the user can answer. `timeout`
/// counts only the time since Neovim was last seen at a prompt.
///
/// # Errors
///
/// Neovim did not answer within `timeout` and was not at a prompt.
pub async fn await_past_prompts<T>(
    nvim: &Nvim,
    request: impl Future<Output = T>,
    timeout: Duration,
    mut on_prompt: impl FnMut(),
) -> Result<T, String> {
    let mut request = std::pin::pin!(request);
    let mut since_prompt = tokio::time::Instant::now();
    loop {
        if let Ok(answer) = tokio::time::timeout(PROMPT_POLL, &mut request).await {
            return Ok(answer);
        }
        match tokio::time::timeout(PROBE_TIMEOUT, nvim.get_mode()).await {
            Ok(Ok(mode)) if is_at_prompt(&mode) => {
                since_prompt = tokio::time::Instant::now();
                on_prompt();
            }
            _ if since_prompt.elapsed() >= timeout => {
                return Err(format!("nvim did not answer within {timeout:?}"));
            }
            _ => {}
        }
    }
}

/// Asks Neovim to write all modified file buffers and quit (see `save.lua`).
/// `exited` resolves when the process has ended ([`Session::exited`]).
/// Gives up after `timeout`, unless Neovim is then waiting at a prompt.
pub async fn save_and_quit(
    nvim: &Nvim,
    exited: impl Future<Output = ExitInfo>,
    timeout: Duration,
) -> QuitOutcome {
    let mut exited = std::pin::pin!(exited);
    // A request would wait behind a visible prompt; let the user answer it first.
    match tokio::time::timeout(PROBE_TIMEOUT, nvim.get_mode()).await {
        Ok(Ok(mode)) if is_at_prompt(&mode) => return QuitOutcome::Prompt,
        Ok(Ok(_)) => {}
        Ok(Err(err)) => {
            return tokio::time::timeout(timeout, &mut exited)
                .await
                .map_or_else(
                    |_| QuitOutcome::NoAnswer(err.to_string()),
                    QuitOutcome::Quit,
                );
        }
        Err(_) => return QuitOutcome::NoAnswer(format!("no answer within {PROBE_TIMEOUT:?}")),
    }
    let save = async {
        match nvim
            .exec_lua(SAVE_AND_QUIT_LUA, vec![Value::from(SAVE_LUA)])
            .await
        {
            Ok(value) => match parse_unsaved(&value) {
                // Quitting did not end the process right away; wait for it.
                Ok(unsaved) if unsaved.is_empty() => QuitOutcome::Quit((&mut exited).await),
                Ok(unsaved) => QuitOutcome::Unsaved(unsaved),
                Err(err) => QuitOutcome::Refused(err),
            },
            Err(err) => match *err {
                nvim_rs::error::CallError::NeovimError(_, message) => QuitOutcome::Refused(message),
                // The connection closed: Neovim is quitting.
                _ => QuitOutcome::Quit((&mut exited).await),
            },
        }
    };
    match tokio::time::timeout(timeout, save).await {
        Ok(QuitOutcome::Refused(message)) => {
            // save.lua reports its own problems; this one it could not.
            let show =
                "local m = ... vim.schedule(function() vim.notify(m, vim.log.levels.ERROR) end)";
            let text = format!("querymoon: not closing, saving failed: {message}");
            let _ =
                tokio::time::timeout(PROBE_TIMEOUT, nvim.exec_lua(show, vec![Value::from(text)]))
                    .await;
            QuitOutcome::Refused(message)
        }
        Ok(outcome) => outcome,
        // Saving may have opened a prompt (e.g. "file changed since reading").
        Err(_) => match tokio::time::timeout(PROBE_TIMEOUT, nvim.get_mode()).await {
            Ok(Ok(mode)) if is_at_prompt(&mode) => QuitOutcome::Prompt,
            _ => QuitOutcome::NoAnswer(format!("no answer within {timeout:?}")),
        },
    }
}

impl Session {
    /// Spawns Neovim and attaches as a UI. User config runs after the attach.
    ///
    /// # Errors
    ///
    /// [`StartError`] if the process cannot be spawned or refuses the attach.
    pub async fn start<H>(opts: &LaunchOptions, handler: H) -> Result<Self, StartError>
    where
        H: Handler<Writer = Writer>,
    {
        let mut cmd = command(opts);
        let (nvim, io, child) = create::new_child_cmd(&mut cmd, handler)
            .await
            .map_err(StartError::Spawn)?;
        let pid = child.id();
        let (kill_tx, kill_rx) = oneshot::channel();
        let (exit_tx, exit_rx) = watch::channel(None);
        watch_process(child, kill_rx, exit_tx);
        let mut session = Self {
            nvim,
            pid,
            io,
            kill: Some(kill_tx),
            exit: exit_rx,
        };
        let options = ui_options();
        let attach =
            session
                .nvim
                .ui_attach(i64::from(opts.width), i64::from(opts.height), &options);
        if let Err(err) = attach.await {
            session.kill().await;
            return Err(StartError::Attach(err.to_string()));
        }
        Ok(session)
    }

    /// Reads version, cwd and the `vim.g.querymoon` flag; see [`info`].
    ///
    /// # Errors
    ///
    /// Describes an RPC failure or unexpected answer.
    pub async fn info(&self) -> Result<Info, String> {
        info(&self.nvim).await
    }

    /// Activates the `querymoon` plugin; see [`attach_plugin`].
    ///
    /// # Errors
    ///
    /// The RPC calls fail or the plugin cannot be loaded.
    pub async fn attach_plugin(
        &self,
        socket: &std::path::Path,
        working_dir: &std::path::Path,
        keymaps: &[(String, String)],
        nerd_font: bool,
    ) -> Result<(), String> {
        attach_plugin(&self.nvim, socket, working_dir, keymaps, nerd_font).await
    }

    /// Opens a file with the plugin's configured open command; see [`open_file`].
    ///
    /// # Errors
    ///
    /// The RPC call fails or the plugin is not loaded.
    pub async fn open_file(&self, path: &std::path::Path) -> Result<(), String> {
        open_file(&self.nvim, path).await
    }

    /// OS process id, if still known.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// A future that resolves when the process has ended, however that happened.
    /// Independent of the session's lifetime.
    pub fn exited(&self) -> impl Future<Output = ExitInfo> + Send + 'static {
        let mut exit = self.exit.clone();
        async move {
            let unknown = ExitInfo {
                code: None,
                signal: None,
            };
            exit.wait_for(Option::is_some)
                .await
                .map_or(unknown, |info| info.unwrap_or(unknown))
        }
    }

    /// Whether the process has ended.
    #[must_use]
    pub fn has_exited(&self) -> bool {
        self.exit.borrow().is_some()
    }

    /// Kills the process, waits until it is gone and stops the RPC loop.
    pub async fn kill(&mut self) {
        if let Some(kill) = self.kill.take() {
            let _ = kill.send(());
        }
        self.exited().await;
        self.io.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> LaunchOptions {
        LaunchOptions {
            nvim: PathBuf::from("/usr/bin/nvim"),
            cwd: PathBuf::from("/work"),
            width: 80,
            height: 24,
            env: vec![("XDG_CONFIG_HOME".into(), "/tmp/cfg".into())],
        }
    }

    #[test]
    fn command_embeds_and_sets_flag_before_config() {
        let cmd = command(&opts());
        let std = cmd.as_std();
        assert_eq!(std.get_program(), "/usr/bin/nvim");
        let args: Vec<_> = std.get_args().collect();
        assert_eq!(
            args,
            [
                "--embed",
                "--cmd",
                SET_FLAG_CMD,
                "--cmd",
                RUNTIME_PATH_CMD,
                "--cmd",
                CLEAR_GUIFONT_CMD
            ]
        );
        assert_eq!(std.get_current_dir(), Some(std::path::Path::new("/work")));
        let envs: Vec<_> = std.get_envs().collect();
        assert_eq!(
            envs,
            [(
                std::ffi::OsStr::new("XDG_CONFIG_HOME"),
                Some(std::ffi::OsStr::new("/tmp/cfg"))
            )]
        );
    }

    #[test]
    fn ui_options_request_rgb_and_linegrid() {
        let map = ui_options().to_value_map();
        let get = |key: &str| {
            map.as_map()
                .unwrap()
                .iter()
                .find(|(k, _)| k.as_str() == Some(key))
                .map(|(_, v)| v.clone())
        };
        assert_eq!(get("rgb"), Some(Value::from(true)));
        assert_eq!(get("ext_linegrid"), Some(Value::from(true)));
    }

    #[test]
    fn parses_info() {
        let value = Value::from(vec![
            Value::from("0.13.0"),
            Value::from("/work"),
            Value::from(true),
        ]);
        assert_eq!(
            parse_info(&value),
            Ok(Info {
                version: "0.13.0".into(),
                cwd: PathBuf::from("/work"),
                querymoon_flag: true,
            })
        );
    }

    #[test]
    fn rejects_malformed_info() {
        for value in [
            Value::from("nope"),
            Value::from(vec![Value::from("0.13.0")]),
            Value::from(vec![Value::from(1), Value::from("/w"), Value::from(true)]),
            Value::from(vec![Value::from("v"), Value::from(2), Value::from(true)]),
            Value::from(vec![Value::from("v"), Value::from("/w"), Value::from(1)]),
        ] {
            let err = parse_info(&value).unwrap_err();
            assert!(err.starts_with("unexpected info from nvim"), "{err}");
        }
    }

    #[test]
    fn exit_info_descriptions() {
        let info = |code, signal| ExitInfo { code, signal };
        assert!(info(Some(0), None).is_clean());
        assert_eq!(info(Some(0), None).describe(), "exited normally");
        assert!(!info(Some(1), None).is_clean());
        assert_eq!(info(Some(1), None).describe(), "exited with code 1");
        assert_eq!(info(None, Some(9)).describe(), "was killed by signal 9");
        assert_eq!(info(None, None).describe(), "ended for an unknown reason");
    }

    fn entry(name: &str, reason: &str) -> Value {
        Value::Map(vec![
            (Value::from("name"), Value::from(name)),
            (Value::from("reason"), Value::from(reason)),
        ])
    }

    #[test]
    fn parses_unsaved_buffers() {
        assert_eq!(parse_unsaved(&Value::Map(vec![])), Ok(vec![]));
        assert_eq!(parse_unsaved(&Value::Array(vec![])), Ok(vec![]));
        assert_eq!(
            parse_unsaved(&Value::Array(vec![
                entry("a.sql", "is read-only"),
                entry("[No Name] (buffer 3)", "has no file name"),
            ])),
            Ok(vec![
                UnsavedBuffer {
                    name: "a.sql".into(),
                    reason: "is read-only".into()
                },
                UnsavedBuffer {
                    name: "[No Name] (buffer 3)".into(),
                    reason: "has no file name".into()
                },
            ])
        );
        for value in [
            Value::from("nope"),
            Value::Array(vec![Value::from(1)]),
            Value::Array(vec![Value::Map(vec![(
                Value::from("name"),
                Value::from("x"),
            )])]),
        ] {
            let err = parse_unsaved(&value).unwrap_err();
            assert!(err.starts_with("unexpected save answer"), "{err}");
        }
    }

    #[test]
    fn detects_prompts_from_the_mode() {
        let mode = |mode: &str, blocking: bool| {
            vec![
                (Value::from("mode"), Value::from(mode)),
                (Value::from("blocking"), Value::from(blocking)),
            ]
        };
        assert!(!is_at_prompt(&mode("n", false)));
        assert!(!is_at_prompt(&mode("i", false)));
        assert!(is_at_prompt(&mode("n", true)));
        assert!(is_at_prompt(&mode("r", false)));
        assert!(is_at_prompt(&mode("rm", false)));
        assert!(is_at_prompt(&mode("r?", false)));
        assert!(!is_at_prompt(&[]));
    }

    #[test]
    fn closes_only_when_nothing_is_lost_or_neovim_does_not_answer() {
        let clean = ExitInfo {
            code: Some(0),
            signal: None,
        };
        let unsaved = UnsavedBuffer {
            name: "a.sql".into(),
            reason: "is read-only".into(),
        };
        let cases = [
            (QuitOutcome::NotRunning, true, "neovim was not running"),
            (
                QuitOutcome::Quit(clean),
                true,
                "all buffers saved, neovim exited normally",
            ),
            (
                QuitOutcome::NoAnswer("no answer within 5s".into()),
                true,
                "neovim did not answer: no answer within 5s",
            ),
            (
                QuitOutcome::Unsaved(vec![unsaved.clone(), unsaved]),
                false,
                "unsaved changes: a.sql (is read-only), a.sql (is read-only)",
            ),
            (
                QuitOutcome::Refused("boom".into()),
                false,
                "neovim could not save: boom",
            ),
            (QuitOutcome::Prompt, false, "neovim is waiting at a prompt"),
        ];
        for (outcome, may_close, description) in cases {
            assert_eq!(outcome.may_close(), may_close, "{outcome:?}");
            assert_eq!(outcome.describe(), description);
        }
    }

    #[test]
    fn start_errors_are_readable() {
        let spawn = StartError::Spawn(std::io::Error::other("no such file"));
        assert_eq!(spawn.to_string(), "cannot start nvim: no such file");
        let attach = StartError::Attach("refused".into());
        assert_eq!(attach.to_string(), "cannot attach to nvim as a UI: refused");
    }
}

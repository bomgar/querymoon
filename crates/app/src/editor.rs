//! The embedded Neovim editor: launching it and tracking its status for the UI.

use crate::clipboard::PasteSource;
use crate::paths;
use querymoon_nvim::discovery::{self, SearchContext};
use querymoon_nvim::grid::{Frame, Grid};
use querymoon_nvim::session::{
    LaunchOptions, QuitOutcome, SAVE_TIMEOUT, STARTUP_TIMEOUT, Session, await_past_prompts,
};
use querymoon_nvim::ui::{PluginEvent, RedrawHandler};
use querymoon_nvim::version;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// Event name used to push [`EditorStatus`] changes to the frontend.
pub const STATUS_EVENT: &str = "editor-status";

/// Initial grid size until the frontend reports the real pane size (slice 4).
const INITIAL_SIZE: (u16, u16) = (80, 24);

/// Lifecycle of the embedded Neovim, as shown in the editor pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum EditorStatus {
    Starting,
    /// Still starting, but Neovim waits at a prompt (e.g. "-- More --" from the
    /// user's config): the editor is shown so the user can answer it (#126).
    Prompt,
    Ready {
        /// Neovim version (from `nvim --version`).
        version: String,
        /// The executable in use, for display.
        nvim_path: String,
        /// Neovim's working directory, for display.
        cwd: String,
        /// `vim.g.querymoon` as read back from Neovim; `None` if it did not answer.
        querymoon_flag: Option<bool>,
    },
    Failed {
        message: String,
    },
    /// Neovim ended after it was running (`:qa`, crash, killed).
    Exited {
        message: String,
        /// False for a normal exit with status 0.
        crashed: bool,
    },
}

impl EditorStatus {
    /// The status after Neovim ended with `info`.
    #[must_use]
    pub fn exited(info: &querymoon_nvim::session::ExitInfo) -> Self {
        Self::Exited {
            message: format!("Neovim {}.", info.describe()),
            crashed: !info.is_clean(),
        }
    }
}

/// Everything needed to launch the editor.
#[derive(Debug, Clone)]
pub struct LaunchInput {
    /// `nvim` from config.toml, unexpanded.
    pub configured_nvim: Option<String>,
    pub path_var: Option<OsString>,
    pub home: PathBuf,
    pub working_dir: PathBuf,
    /// Extra environment for the Neovim process.
    pub env: Vec<(OsString, OsString)>,
    /// The querymoon plugin to activate after startup, if any.
    pub plugin: Option<PluginSetup>,
}

/// Where the querymoon plugin's runtime and the language server socket are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSetup {
    pub runtime: PathBuf,
    pub socket: PathBuf,
    /// Buffer-local mappings in SQL buffers: (plugin action, keys).
    pub keymaps: Vec<(String, String)>,
    /// Installed icon fonts: with a Nerd Font, the run signs use its icons.
    pub icon_fonts: Arc<crate::fonts::IconFonts>,
}

/// The buffer currently shown in Neovim, as far as the app cares.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ActiveBuffer {
    /// File path of a normal file buffer; `None` for unnamed or special buffers.
    pub path: Option<PathBuf>,
    /// The connection the file belongs to (from its location).
    pub connection_id: Option<String>,
}

impl ActiveBuffer {
    /// The active buffer after a `BufEnter` in `working_dir`; `None` for other
    /// events.
    #[must_use]
    pub fn from_event(event: &PluginEvent, working_dir: &std::path::Path) -> Option<Self> {
        match event {
            PluginEvent::BufEnter { path, buftype, .. } => {
                let path = path.clone().filter(|_| buftype.is_empty());
                let connection_id = path
                    .as_deref()
                    .and_then(|p| querymoon_lsp::binding::connection_for(p, working_dir))
                    .map(|id| id.to_string());
                Some(Self {
                    path,
                    connection_id,
                })
            }
            PluginEvent::Theme { .. }
            | PluginEvent::OpenLog
            | PluginEvent::OpenSettings
            | PluginEvent::EditPreviewClosed { .. } => None,
        }
    }
}

/// Event name used to push [`ActiveBuffer`] changes to the frontend.
pub const ACTIVE_BUFFER_EVENT: &str = "editor-active-buffer";

/// Receives every active-buffer change.
pub type BufferPublisher = Arc<dyn Fn(&ActiveBuffer) + Send + Sync>;

/// Receives the colorscheme whenever Neovim reports it.
pub type ThemePublisher = Arc<dyn Fn(crate::theme::NvimColors) + Send + Sync>;

/// Called when the user asks for the settings in Neovim.
pub type SettingsOpener = Arc<dyn Fn() + Send + Sync>;

type PreviewClosed = Arc<dyn Fn(u64) + Send + Sync>;

/// The colorscheme a theme event describes.
#[must_use]
pub fn colors_from_event(event: &PluginEvent) -> Option<crate::theme::NvimColors> {
    let PluginEvent::Theme { background, groups } = event else {
        return None;
    };
    Some(crate::theme::NvimColors {
        scheme: if background == "light" {
            crate::theme::Scheme::Light
        } else {
            crate::theme::Scheme::Dark
        },
        groups: groups
            .iter()
            .map(|(name, fg, bg)| (name.clone(), crate::theme::Highlight { fg: *fg, bg: *bg }))
            .collect(),
    })
}

/// The lines of the edit preview (and of SQL shown or appended to a buffer):
/// each statement's lines, a blank line between statements.
#[must_use]
pub fn preview_lines(statements: &[String]) -> Vec<String> {
    let mut lines = Vec::new();
    for (i, statement) in statements.iter().enumerate() {
        if i > 0 {
            lines.push(String::new());
        }
        lines.extend(statement.lines().map(str::to_owned));
    }
    lines
}

/// A spawned, UI-attached Neovim whose startup (the user's config) may still run.
pub struct Spawned {
    pub session: Session,
    /// Neovim version (from `nvim --version`).
    pub version: String,
    /// The executable in use, for display.
    pub nvim_path: String,
}

/// Finds, version-checks and starts Neovim with `handler` receiving its redraws.
///
/// # Errors
///
/// What went wrong, for [`EditorStatus::Failed`].
pub async fn spawn(input: &LaunchInput, handler: RedrawHandler) -> Result<Spawned, String> {
    let display = |p: &std::path::Path| paths::display_path(p, &input.home);

    let ctx = SearchContext {
        configured: input
            .configured_nvim
            .as_deref()
            .map(|raw| paths::expand_home(raw.trim(), &input.home)),
        path_var: input.path_var.clone(),
        home: Some(input.home.clone()),
    };
    let nvim = discovery::find(&ctx).map_err(|err| {
        tracing::error!("editor failed to start: {err}");
        err.to_string()
    })?;
    let found_version = version::probe(&nvim)
        .await
        .map_err(|err| {
            if matches!(err, version::ProbeError::Unrecognised(_)) {
                tracing::error!(sensitive = %err, "editor failed to start: unrecognised nvim --version output");
            } else {
                tracing::error!("editor failed to start: {err}");
            }
            format!("{}: {err}", display(&nvim))
        })?;
    // Extended PATH first so explicit `input.env` entries still win (#49).
    let mut env = vec![("PATH".into(), discovery::child_path(&ctx, &nvim))];
    env.extend(input.env.iter().cloned());
    if let Some(plugin) = &input.plugin {
        env.push((
            querymoon_nvim::session::RUNTIME_ENV.into(),
            plugin.runtime.clone().into_os_string(),
        ));
    }
    let opts = LaunchOptions {
        nvim: nvim.clone(),
        cwd: input.working_dir.clone(),
        width: INITIAL_SIZE.0,
        height: INITIAL_SIZE.1,
        env,
    };
    let session = Session::start(&opts, handler)
        .await
        .map_err(|err| {
            match &err {
                querymoon_nvim::session::StartError::Spawn(_) => tracing::error!("editor failed to start: {err}"),
                querymoon_nvim::session::StartError::Attach(_) => tracing::error!(sensitive = %err, "editor failed to start: cannot attach to Neovim as a UI"),
            }
            err.to_string()
        })?;
    Ok(Spawned {
        session,
        version: found_version.to_string(),
        nvim_path: display(&nvim),
    })
}

/// Waits until Neovim has started (its answers come after the user's config ran),
/// activates the querymoon plugin and returns [`EditorStatus::Ready`]. Never
/// fails: an unanswered or failed request is logged and reported as unknown.
///
/// While Neovim waits at a prompt (e.g. "-- More --" because the config printed
/// more than fits) `on_prompt` is called, so the editor can be shown and the user
/// can answer it; that time does not count against `timeout` (#126).
///
/// `timeout` ([`STARTUP_TIMEOUT`] in the app) only decides how long startup waits
/// for Neovim before the editor is ready: the plugin attach is still sent and
/// completed by a task of its own once a busy Neovim answers.
pub async fn finish_startup(
    nvim: &querymoon_nvim::session::Nvim,
    version: String,
    nvim_path: String,
    input: &LaunchInput,
    timeout: std::time::Duration,
    mut on_prompt: impl FnMut(),
) -> EditorStatus {
    // Give command installation its own task so that a slow user config
    // outlasting the startup wait cannot leave the command unregistered.
    let task_nvim = nvim.clone();
    let command = tokio::spawn(async move {
        if let Err(err) = querymoon_nvim::session::install_app_commands(&task_nvim).await {
            tracing::warn!(sensitive = %err, "cannot register QuerymoonLog and QuerymoonSettings");
        }
    });
    let info = async {
        let _ = command.await;
        querymoon_nvim::session::info(nvim).await
    };
    let display = |p: &std::path::Path| paths::display_path(p, &input.home);
    let (cwd, querymoon_flag) = match await_past_prompts(nvim, info, timeout, &mut on_prompt).await
    {
        Ok(Ok(info)) => (info.cwd, Some(info.querymoon_flag)),
        Ok(Err(err)) | Err(err) => {
            tracing::warn!(sensitive = %err, "nvim started but did not report its state");
            (input.working_dir.clone(), None)
        }
    };
    if let Some(plugin) = &input.plugin {
        let nerd_font = plugin.icon_fonts.nerd_font().await;
        let (task_nvim, socket, working_dir, keymaps) = (
            nvim.clone(),
            plugin.socket.clone(),
            input.working_dir.clone(),
            plugin.keymaps.clone(),
        );
        // A task of its own: not given up with the wait below. A replaced
        // session's Neovim is killed, so its attach just fails.
        let attach = tokio::spawn(async move {
            let attached = querymoon_nvim::session::attach_plugin(
                &task_nvim,
                &socket,
                &working_dir,
                &keymaps,
                nerd_font,
            )
            .await;
            if let Err(err) = attached {
                // The editor still works; only SQL language features are missing.
                tracing::warn!(sensitive = %err, "cannot attach the querymoon plugin");
            }
        });
        if await_past_prompts(nvim, attach, timeout, &mut on_prompt)
            .await
            .is_err()
        {
            tracing::warn!(
                "the querymoon plugin is still attaching after {timeout:?}; \
                 SQL features follow once Neovim answers"
            );
        }
    }
    EditorStatus::Ready {
        version,
        nvim_path,
        cwd: display(&cwd),
        querymoon_flag,
    }
}

/// Delivers frames to the attached frontend (wraps a Tauri channel).
pub type FrontendSink = Box<dyn Fn(&Frame) -> Result<(), String> + Send + Sync>;

/// A write from the frontend to Neovim. They are queued per session and applied
/// strictly in arrival order, so keys, clicks and resizes cannot overtake each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputOp {
    /// Keys in Neovim notation.
    Keys(String),
    /// Pasted text (`nvim_paste`, like a terminal's bracketed paste).
    Paste(Pasted),
    Mouse(MouseInput),
    Resize {
        width: u16,
        height: u16,
    },
}

/// What a paste inserts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pasted {
    Text(String),
    /// Read when the paste's turn in the queue comes, so keys typed right after
    /// the paste shortcut cannot overtake it while the clipboard is read.
    From(PasteSource),
}

/// Applies the queued writes one after another, each finished before the next
/// starts, until every sender is gone. Failures are logged; they do not stop the
/// queue.
pub async fn drain_input<F, Fut>(
    mut queue: tokio::sync::mpsc::UnboundedReceiver<InputOp>,
    mut apply: F,
) where
    F: FnMut(InputOp) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    while let Some(op) = queue.recv().await {
        if let Err(err) = apply(op).await {
            tracing::warn!(sensitive = %err, "editor input not delivered");
        }
    }
}

/// Sends one write to Neovim. Input, mouse and resize requests are answered by
/// Neovim even while it shows a prompt, so this does not stall the queue.
async fn apply_input(nvim: &querymoon_nvim::session::Nvim, op: InputOp) -> Result<(), String> {
    match op {
        InputOp::Keys(keys) => nvim.input(&keys).await.map(drop),
        InputOp::Paste(pasted) => {
            let text = match pasted {
                Pasted::Text(text) => text,
                Pasted::From(source) => {
                    tauri::async_runtime::spawn_blocking(move || crate::clipboard::read(source))
                        .await
                        .map_err(|e| e.to_string())??
                }
            };
            if text.is_empty() {
                return Ok(());
            }
            // `false` means Neovim did not take the paste (e.g. at a prompt):
            // nothing more to do, as a terminal would just drop it too.
            nvim.paste(&text, true, -1).await.map(drop)
        }
        InputOp::Mouse(event) => {
            nvim.input_mouse(
                &event.button,
                &event.action,
                &event.modifier,
                0,
                i64::from(event.row),
                i64::from(event.col),
            )
            .await
        }
        InputOp::Resize { width, height } => {
            nvim.ui_try_resize(i64::from(width), i64::from(height))
                .await
        }
    }
    .map_err(|e| e.to_string())
}

/// Editor state shared between the Tauri commands and the launch task.
pub struct Editor {
    log: Option<crate::logging::AppLog>,
    status: Mutex<EditorStatus>,
    session: tokio::sync::Mutex<Option<Session>>,
    /// The running session's input queue; replaced with the session.
    input: Mutex<Option<tokio::sync::mpsc::UnboundedSender<InputOp>>>,
    grid: Mutex<Option<Arc<Mutex<Grid>>>>,
    frontend: Mutex<Option<FrontendSink>>,
    launch: Mutex<Option<LaunchInput>>,
    publisher: Mutex<Option<StatusPublisher>>,
    active: Mutex<ActiveBuffer>,
    buffer_publisher: Mutex<Option<BufferPublisher>>,
    theme_publisher: Mutex<Option<ThemePublisher>>,
    settings_opener: Mutex<Option<SettingsOpener>>,
    preview_closed: Mutex<Option<PreviewClosed>>,
    /// Incremented per start, so exits of replaced sessions are ignored.
    generation: AtomicU64,
}

/// Receives every status change (e.g. to emit it to the frontend).
pub type StatusPublisher = Arc<dyn Fn(&EditorStatus) + Send + Sync>;

impl Default for Editor {
    fn default() -> Self {
        Self {
            log: None,
            status: Mutex::new(EditorStatus::Starting),
            session: tokio::sync::Mutex::new(None),
            input: Mutex::new(None),
            grid: Mutex::new(None),
            frontend: Mutex::new(None),
            launch: Mutex::new(None),
            publisher: Mutex::new(None),
            active: Mutex::new(ActiveBuffer::default()),
            buffer_publisher: Mutex::new(None),
            theme_publisher: Mutex::new(None),
            settings_opener: Mutex::new(None),
            preview_closed: Mutex::new(None),
            generation: AtomicU64::new(0),
        }
    }
}

/// [`Editor::start`] was called while a start is in progress, or unconfigured.
pub const ALREADY_STARTING: &str = "neovim is already starting";
pub const NOT_CONFIGURED: &str = "editor is not configured";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Neovim is not running, so input cannot be delivered.
pub const NOT_RUNNING: &str = "neovim is not running";

/// A mouse event from the frontend, for `nvim_input_mouse`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct MouseInput {
    /// `left`, `right`, `middle`, `wheel` (or `move`).
    #[cfg_attr(feature = "ts", ts(type = r#""left" | "right" | "middle" | "wheel""#))]
    pub button: String,
    /// `press`, `drag`, `release`; for the wheel `up`, `down`, `left`, `right`.
    #[cfg_attr(
        feature = "ts",
        ts(type = r#""press" | "drag" | "release" | "up" | "down" | "left" | "right""#)
    )]
    pub action: String,
    /// Modifier letters, e.g. `CS` for Ctrl+Shift.
    pub modifier: String,
    pub row: u16,
    pub col: u16,
}

impl MouseInput {
    /// Checks the combination against what Neovim accepts.
    ///
    /// # Errors
    ///
    /// Describes the invalid field.
    pub fn validate(&self) -> Result<(), String> {
        let actions: &[&str] = match self.button.as_str() {
            "left" | "right" | "middle" => &["press", "drag", "release"],
            "wheel" => &["up", "down", "left", "right"],
            "move" => &[""],
            other => return Err(format!("invalid mouse button {other:?}")),
        };
        if !actions.contains(&self.action.as_str()) {
            return Err(format!(
                "invalid action {:?} for mouse button {:?}",
                self.action, self.button
            ));
        }
        if !self.modifier.chars().all(|c| "CSAD".contains(c)) {
            return Err(format!("invalid mouse modifier {:?}", self.modifier));
        }
        Ok(())
    }
}

impl Editor {
    /// The latest status.
    ///
    /// # Panics
    ///
    /// Panics if the status lock was poisoned by a panicking thread.
    #[must_use]
    pub fn status(&self) -> EditorStatus {
        self.status.lock().expect("editor status lock").clone()
    }

    /// Replaces the status; returns the new value for publishing.
    ///
    /// # Panics
    ///
    /// Panics if the status lock was poisoned by a panicking thread.
    pub fn set_status(&self, status: EditorStatus) -> EditorStatus {
        let mut current = self.status.lock().expect("editor status lock");
        current.clone_from(&status);
        status
    }

    /// Keeps the running session (replacing and killing any previous one) and
    /// gives it a fresh input queue.
    pub async fn set_session(&self, session: Option<Session>) {
        let mut slot = self.session.lock().await;
        let queue = session.as_ref().map(|s| {
            let nvim = s.nvim.clone();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            tokio::spawn(drain_input(rx, move |op| {
                let nvim = nvim.clone();
                async move { apply_input(&nvim, op).await }
            }));
            tx
        });
        // Dropping the old sender ends the old session's drain task.
        *lock(&self.input) = queue;
        if let Some(mut old) = std::mem::replace(&mut *slot, session) {
            old.kill().await;
        }
    }

    /// Queues a write for the running Neovim.
    fn enqueue(&self, op: InputOp) -> Result<(), String> {
        lock(&self.input)
            .as_ref()
            .ok_or_else(|| NOT_RUNNING.to_owned())?
            .send(op)
            .map_err(|_| NOT_RUNNING.to_owned())
    }

    /// Sets how Neovim is launched and where status changes are published.
    pub fn configure(&self, input: LaunchInput, publisher: StatusPublisher) {
        *lock(&self.launch) = Some(input);
        *lock(&self.publisher) = Some(publisher);
    }

    /// Sets where active-buffer changes are published.
    pub fn on_active_buffer(&self, publisher: BufferPublisher) {
        *lock(&self.buffer_publisher) = Some(publisher);
    }

    /// Publishes colorschemes reported by Neovim.
    pub fn on_theme(&self, publisher: ThemePublisher) {
        *lock(&self.theme_publisher) = Some(publisher);
    }

    /// Sets what `:QuerymoonSettings` does.
    pub fn on_open_settings(&self, opener: SettingsOpener) {
        *lock(&self.settings_opener) = Some(opener);
    }

    /// The buffer currently shown in Neovim.
    #[must_use]
    pub fn active_buffer(&self) -> ActiveBuffer {
        lock(&self.active).clone()
    }

    /// Handles previews closed when the language server is unavailable.
    pub fn on_preview_closed(&self, handler: PreviewClosed) {
        *lock(&self.preview_closed) = Some(handler);
    }

    fn on_plugin_event(&self, event: &PluginEvent) {
        if let PluginEvent::EditPreviewClosed { id } = event {
            let handler = lock(&self.preview_closed).clone();
            if let Some(closed) = handler {
                closed(*id);
            }
            return;
        }
        if let Some(colors) = colors_from_event(event) {
            let publisher = lock(&self.theme_publisher).clone();
            if let Some(publish) = publisher {
                publish(colors);
            }
            return;
        }
        if *event == PluginEvent::OpenSettings {
            let opener = lock(&self.settings_opener).clone();
            if let Some(open) = opener {
                open();
            }
            return;
        }
        let Some(working_dir) = lock(&self.launch).as_ref().map(|i| i.working_dir.clone()) else {
            return;
        };
        let Some(active) = ActiveBuffer::from_event(event, &working_dir) else {
            return;
        };
        {
            let mut current = lock(&self.active);
            if *current == active {
                return;
            }
            current.clone_from(&active);
        }
        let publisher = lock(&self.buffer_publisher).clone();
        if let Some(publish) = publisher {
            publish(&active);
        }
    }

    pub(crate) fn with_log(log: crate::logging::AppLog) -> Self {
        Self {
            log: Some(log),
            ..Self::default()
        }
    }

    pub(crate) async fn open_log(&self) -> Result<(), String> {
        let log = self.log.as_ref().ok_or("Logging unavailable")?;
        let result = match self.nvim().await {
            Ok(nvim) => log.open(&nvim).await,
            Err(err) => Err(err),
        };
        result.map_err(|err| match log.path() {
            Some(path) => format!("{err}. Log: {}", path.display()),
            None => err,
        })
    }

    /// Opens a file in Neovim with the plugin's open command.
    ///
    /// # Errors
    ///
    /// [`NOT_RUNNING`] without a session, or the RPC error.
    pub async fn open_file(&self, path: &std::path::Path) -> Result<(), String> {
        // Not under the session lock: input, restart and exit handling need it.
        let nvim = self.nvim().await?;
        querymoon_nvim::session::open_file(&nvim, path).await
    }

    /// After a file was renamed on disk: its buffer, if any, takes the new name.
    /// Nothing to do while Neovim is not running.
    ///
    /// # Errors
    ///
    /// The RPC error.
    pub async fn file_renamed(
        &self,
        old: &std::path::Path,
        new: &std::path::Path,
    ) -> Result<(), String> {
        match self.nvim().await {
            Ok(nvim) => querymoon_nvim::session::file_renamed(&nvim, old, new).await,
            Err(_) => Ok(()),
        }
    }

    /// After a file was deleted on disk: its buffer, if any, is wiped.
    /// Nothing to do while Neovim is not running.
    ///
    /// # Errors
    ///
    /// The RPC error.
    pub async fn file_deleted(&self, path: &std::path::Path) -> Result<(), String> {
        match self.nvim().await {
            Ok(nvim) => querymoon_nvim::session::file_deleted(&nvim, path).await,
            Err(_) => Ok(()),
        }
    }

    /// Whether a file is open with unsaved changes (`false` while Neovim is not
    /// running).
    ///
    /// # Errors
    ///
    /// The RPC error.
    pub async fn file_modified(&self, path: &std::path::Path) -> Result<bool, String> {
        match self.nvim().await {
            Ok(nvim) => querymoon_nvim::session::file_modified(&nvim, path).await,
            Err(_) => Ok(false),
        }
    }

    /// Shows the statements that save edited result cells in a floating window
    /// in Neovim (applied or aborted from there, through the language server).
    ///
    /// # Errors
    ///
    /// [`NOT_RUNNING`] without a session, or the RPC error.
    pub async fn preview_edits(
        &self,
        preview: &crate::execution::EditPreview,
    ) -> Result<(), String> {
        let nvim = self.nvim().await?;
        querymoon_nvim::session::preview_edits(
            &nvim,
            preview.id,
            &preview.title,
            &preview_lines(&preview.statements),
        )
        .await
    }

    /// Shows SQL to read (statements, a blank line between them) in a
    /// floating window in Neovim.
    ///
    /// # Errors
    ///
    /// [`NOT_RUNNING`] without a session, or the RPC error.
    pub async fn show_sql(&self, title: &str, statements: &[String]) -> Result<(), String> {
        let nvim = self.nvim().await?;
        querymoon_nvim::session::show_sql(&nvim, title, &preview_lines(statements)).await
    }

    /// Appends statements to the loaded buffer of a file, as one change.
    /// `false` when the file has no loaded buffer or Neovim is not running:
    /// then the file is the place to append to.
    ///
    /// # Errors
    ///
    /// The RPC error (e.g. the buffer is not modifiable).
    pub async fn append_to_file(
        &self,
        path: &std::path::Path,
        statements: &[String],
    ) -> Result<bool, String> {
        match self.nvim().await {
            Ok(nvim) => {
                querymoon_nvim::session::append_to_file(&nvim, path, &preview_lines(statements))
                    .await
            }
            Err(_) => Ok(false),
        }
    }

    /// Closes the preview of the edits with this id (or older ones) in Neovim.
    ///
    /// # Errors
    ///
    /// [`NOT_RUNNING`] without a session, or the RPC error.
    pub async fn close_edit_preview(&self, id: u64) -> Result<(), String> {
        let nvim = self.nvim().await?;
        querymoon_nvim::session::close_edit_preview(&nvim, id).await
    }

    fn publish(&self, status: EditorStatus) {
        let status = self.set_status(status);
        let publisher = lock(&self.publisher).clone();
        if let Some(publish) = publisher {
            publish(&status);
        }
    }

    /// (Re)starts Neovim: replaces any running session, publishes `Starting` and
    /// then the outcome, and watches the new process so its exit is published.
    ///
    /// # Errors
    ///
    /// [`NOT_CONFIGURED`] before [`Editor::configure`], [`ALREADY_STARTING`] while
    /// another start is in progress.
    pub async fn start(self: &Arc<Self>) -> Result<(), String> {
        let input = lock(&self.launch)
            .clone()
            .ok_or_else(|| NOT_CONFIGURED.to_owned())?;
        {
            let mut status = lock(&self.status);
            let starting = matches!(*status, EditorStatus::Starting | EditorStatus::Prompt);
            if starting && self.generation.load(Ordering::SeqCst) > 0 {
                return Err(ALREADY_STARTING.to_owned());
            }
            *status = EditorStatus::Starting;
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.publish(EditorStatus::Starting);
        self.set_session(None).await;

        let weak: Weak<Self> = Arc::downgrade(self);
        let events_target = Weak::clone(&weak);
        let handler = RedrawHandler::new(Arc::new(move |frame| {
            if let Some(editor) = weak.upgrade() {
                editor.send_frame(&frame);
            }
        }))
        .with_events(Arc::new(move |event| {
            if let Some(editor) = events_target.upgrade() {
                if event == PluginEvent::OpenLog {
                    tokio::spawn(async move {
                        if let Err(message) = editor.open_log().await
                            && let Ok(nvim) = editor.nvim().await
                        {
                            let _ = nvim.err_writeln(&message).await;
                        }
                    });
                } else {
                    editor.on_plugin_event(&event);
                }
            }
        }));
        self.set_grid(Some(handler.grid()));
        let spawned = match spawn(&input, handler).await {
            Ok(spawned) => spawned,
            Err(message) => {
                let message = match self.log.as_ref().and_then(crate::logging::AppLog::path) {
                    Some(path) => format!("{message}\nLog: {}", path.display()),
                    None => message,
                };
                self.publish(EditorStatus::Failed { message });
                return Ok(());
            }
        };
        let nvim = spawned.session.nvim.clone();
        let exited = spawned.session.exited();
        // Held before startup finishes, so input reaches a prompt the user's
        // config raises, and its exit is reported.
        self.set_session(Some(spawned.session)).await;
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let info = exited.await;
            if let Some(editor) = weak.upgrade() {
                editor.on_exit(generation, &info).await;
            }
        });

        let weak = Arc::downgrade(self);
        let status = finish_startup(
            &nvim,
            spawned.version,
            spawned.nvim_path,
            &input,
            STARTUP_TIMEOUT,
            || {
                if let Some(editor) = weak.upgrade() {
                    editor.on_startup_prompt(generation);
                }
            },
        )
        .await;
        // Under the session lock, so an exit cannot be reported in between: a
        // session that ended or was replaced meanwhile is not ready.
        let slot = self.session.lock().await;
        if self.generation.load(Ordering::SeqCst) == generation
            && slot.as_ref().is_some_and(|s| !s.has_exited())
        {
            self.publish(status);
        }
        Ok(())
    }

    /// Neovim waits at a prompt while starting: show the editor (once).
    ///
    /// Checked, set and published under the status lock: an exit reported at the
    /// same time sets and publishes its status after this one, so `Prompt` can
    /// never replace `Exited` (which would refuse every restart).
    fn on_startup_prompt(&self, generation: u64) {
        let mut status = lock(&self.status);
        if self.generation.load(Ordering::SeqCst) != generation || *status != EditorStatus::Starting
        {
            return;
        }
        tracing::info!("neovim waits at a prompt while starting");
        *status = EditorStatus::Prompt;
        let publisher = lock(&self.publisher).clone();
        if let Some(publish) = publisher {
            publish(&status);
        }
    }

    async fn on_exit(&self, generation: u64, info: &querymoon_nvim::session::ExitInfo) {
        if self.generation.load(Ordering::SeqCst) != generation {
            return; // A newer session replaced this one on purpose.
        }
        tracing::info!("neovim {}", info.describe());
        self.set_session(None).await;
        self.publish(EditorStatus::exited(info));
    }

    /// Asks Neovim to save its modified buffers and quit (before the app closes
    /// or the editor restarts). The session lock is held only to get the handle.
    ///
    /// A Neovim that does not answer is killed: the app closes anyway, and a
    /// busy Neovim would not notice its closed stdin and keep running (#128).
    pub async fn save_and_quit(&self) -> QuitOutcome {
        let handle = self
            .session
            .lock()
            .await
            .as_ref()
            .map(|s| (s.nvim.clone(), s.exited()));
        let Some((nvim, exited)) = handle else {
            return QuitOutcome::NotRunning;
        };
        let outcome = querymoon_nvim::session::save_and_quit(&nvim, exited, SAVE_TIMEOUT).await;
        if matches!(outcome, QuitOutcome::NoAnswer(_)) {
            tracing::warn!(sensitive = %outcome.describe(), "killing neovim after a failed save");
            self.set_session(None).await;
        }
        outcome
    }

    /// Restarts Neovim, saving a running one's buffers first.
    ///
    /// # Errors
    ///
    /// Neovim could not save everything (and keeps running), or [`Editor::start`]
    /// failed.
    pub async fn restart(self: &Arc<Self>) -> Result<(), String> {
        let outcome = self.save_and_quit().await;
        if !outcome.may_close() {
            return Err(format!("Neovim keeps running: {}", outcome.describe()));
        }
        self.start().await
    }

    /// Whether a session is currently held.
    pub async fn has_session(&self) -> bool {
        self.session.lock().await.is_some()
    }

    /// Sets the grid that snapshots are taken from.
    pub fn set_grid(&self, grid: Option<Arc<Mutex<Grid>>>) {
        *self.grid.lock().unwrap_or_else(PoisonError::into_inner) = grid;
    }

    /// Attaches a frontend: it first receives a snapshot of the current grid (if
    /// any), then every following frame. Replaces a previously attached frontend.
    ///
    /// # Errors
    ///
    /// Returns the sink's error if the snapshot cannot be delivered; the frontend
    /// is not attached in that case.
    pub fn attach(&self, sink: FrontendSink) -> Result<(), String> {
        // Hold the frontend lock while snapshotting so no frame slips in between.
        let mut frontend = self.frontend.lock().unwrap_or_else(PoisonError::into_inner);
        let snapshot = self
            .grid
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|grid| {
                grid.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .snapshot()
            });
        if let Some(frame) = snapshot {
            sink(&frame)?;
        }
        *frontend = Some(sink);
        Ok(())
    }

    /// Sends a frame to the attached frontend, if any. A failing frontend is
    /// detached (it will re-attach and get a snapshot).
    pub fn send_frame(&self, frame: &Frame) {
        let mut frontend = self.frontend.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sink) = frontend.as_ref()
            && let Err(err) = sink(frame)
        {
            tracing::warn!(sensitive = %err, "detaching editor frontend");
            *frontend = None;
        }
    }

    /// Queues keys (in Neovim key notation) for Neovim.
    ///
    /// # Errors
    ///
    /// [`NOT_RUNNING`] without a session.
    pub fn input(&self, keys: &str) -> Result<(), String> {
        self.enqueue(InputOp::Keys(keys.to_owned()))
    }

    /// Queues a paste for Neovim, in order with typed keys. Empty text is
    /// ignored; a clipboard is read when the paste's turn comes (failures are
    /// logged, like other undeliverable input).
    ///
    /// # Errors
    ///
    /// [`NOT_RUNNING`] without a session.
    pub fn paste(&self, pasted: Pasted) -> Result<(), String> {
        if pasted == Pasted::Text(String::new()) {
            return Ok(());
        }
        self.enqueue(InputOp::Paste(pasted))
    }

    /// Queues a grid resize (in cells).
    ///
    /// # Errors
    ///
    /// An invalid size, or [`NOT_RUNNING`] without a session.
    pub fn resize(&self, width: u16, height: u16) -> Result<(), String> {
        if width == 0 || height == 0 {
            return Err(format!("invalid grid size {width}x{height}"));
        }
        self.enqueue(InputOp::Resize { width, height })
    }

    /// Queues a mouse event for Neovim.
    ///
    /// # Errors
    ///
    /// An invalid event, or [`NOT_RUNNING`] without a session.
    pub fn mouse(&self, event: &MouseInput) -> Result<(), String> {
        event.validate()?;
        self.enqueue(InputOp::Mouse(event.clone()))
    }

    async fn nvim(&self) -> Result<querymoon_nvim::session::Nvim, String> {
        self.session
            .lock()
            .await
            .as_ref()
            .map(|s| s.nvim.clone())
            .ok_or_else(|| NOT_RUNNING.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn input(working_dir: &Path, home: &Path) -> LaunchInput {
        LaunchInput {
            configured_nvim: None,
            path_var: std::env::var_os("PATH"),
            home: home.to_path_buf(),
            working_dir: working_dir.to_path_buf(),
            plugin: None,
            env: vec![
                ("XDG_CONFIG_HOME".into(), home.join("config").into()),
                ("XDG_DATA_HOME".into(), home.join("data").into()),
                ("XDG_STATE_HOME".into(), home.join("state").into()),
                ("XDG_CACHE_HOME".into(), home.join("cache").into()),
            ],
        }
    }

    /// Spawns and finishes startup in one go, as [`Editor::start`] does.
    async fn launch(input: LaunchInput, handler: RedrawHandler) -> (EditorStatus, Option<Session>) {
        launch_with(input, handler, STARTUP_TIMEOUT).await
    }

    async fn launch_with(
        input: LaunchInput,
        handler: RedrawHandler,
        timeout: std::time::Duration,
    ) -> (EditorStatus, Option<Session>) {
        match spawn(&input, handler).await {
            Err(message) => (EditorStatus::Failed { message }, None),
            Ok(spawned) => {
                let nvim = spawned.session.nvim.clone();
                let status = finish_startup(
                    &nvim,
                    spawned.version,
                    spawned.nvim_path,
                    &input,
                    timeout,
                    || {},
                )
                .await;
                (status, Some(spawned.session))
            }
        }
    }

    fn quiet() -> RedrawHandler {
        RedrawHandler::new(Arc::new(|_| {}))
    }

    type Received = Arc<Mutex<Vec<Frame>>>;

    fn recording_sink() -> (FrontendSink, Received) {
        let received: Received = Arc::default();
        let store = Arc::clone(&received);
        let sink: FrontendSink = Box::new(move |f: &Frame| {
            store.lock().unwrap().push(f.clone());
            Ok(())
        });
        (sink, received)
    }

    fn grid_with_text() -> Arc<Mutex<Grid>> {
        use querymoon_nvim::Value;
        use querymoon_nvim::redraw::parse_redraw;
        let mut grid = Grid::new();
        let (events, _) = parse_redraw(&[Value::Array(vec![
            "grid_resize".into(),
            Value::Array(vec![1.into(), 2.into(), 1.into()]),
        ])]);
        for e in &events {
            grid.apply(e);
        }
        Arc::new(Mutex::new(grid))
    }

    #[test]
    fn attach_sends_snapshot_then_frames() {
        let editor = Editor::default();
        let grid = grid_with_text();
        editor.set_grid(Some(Arc::clone(&grid)));
        let (sink, received) = recording_sink();
        editor.attach(sink).unwrap();
        let first = grid.lock().unwrap().take_frame();
        editor.send_frame(&first);
        let received = received.lock().unwrap();
        assert_eq!(received.len(), 2);
        assert!(received[0].reset, "snapshot first");
        assert_eq!(received[0].rows.len(), 1);
    }

    #[test]
    fn frames_without_frontend_are_dropped_and_attach_without_grid_works() {
        let editor = Editor::default();
        let frame = grid_with_text().lock().unwrap().snapshot();
        editor.send_frame(&frame);
        let (sink, received) = recording_sink();
        editor.attach(sink).unwrap();
        assert_eq!(received.lock().unwrap().len(), 0);
        editor.send_frame(&frame);
        assert_eq!(received.lock().unwrap().len(), 1);
    }

    #[test]
    fn failing_frontend_is_detached() {
        let editor = Editor::default();
        let calls = Arc::new(Mutex::new(0));
        let counter = Arc::clone(&calls);
        editor
            .attach(Box::new(move |_| {
                *counter.lock().unwrap() += 1;
                Err("closed".into())
            }))
            .unwrap();
        let frame = grid_with_text().lock().unwrap().snapshot();
        editor.send_frame(&frame);
        editor.send_frame(&frame);
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[test]
    fn failed_snapshot_does_not_attach() {
        let editor = Editor::default();
        editor.set_grid(Some(grid_with_text()));
        let err = editor
            .attach(Box::new(|_| Err("closed".into())))
            .unwrap_err();
        assert_eq!(err, "closed");
        let (sink, received) = recording_sink();
        editor.attach(sink).unwrap();
        assert_eq!(received.lock().unwrap().len(), 1);
    }

    #[test]
    fn input_without_session_fails() {
        let editor = Editor::default();
        assert_eq!(editor.input("i"), Err(NOT_RUNNING.to_owned()));
        assert_eq!(editor.resize(80, 24), Err(NOT_RUNNING.to_owned()));
        assert_eq!(
            editor.paste(Pasted::Text("x".into())),
            Err(NOT_RUNNING.to_owned())
        );
        assert_eq!(
            editor.paste(Pasted::From(PasteSource::Clipboard)),
            Err(NOT_RUNNING.to_owned())
        );
        // Nothing to paste: nothing to send, so no error either.
        assert_eq!(editor.paste(Pasted::Text(String::new())), Ok(()));
        assert_eq!(
            editor.mouse(&mouse("left", "press", "")),
            Err(NOT_RUNNING.to_owned())
        );
    }

    fn mouse(button: &str, action: &str, modifier: &str) -> MouseInput {
        MouseInput {
            button: button.into(),
            action: action.into(),
            modifier: modifier.into(),
            row: 1,
            col: 2,
        }
    }

    #[test]
    fn mouse_input_validation() {
        for ok in [
            mouse("left", "press", ""),
            mouse("right", "drag", "CS"),
            mouse("middle", "release", "AD"),
            mouse("wheel", "down", "C"),
            mouse("wheel", "left", ""),
            mouse("move", "", ""),
        ] {
            assert_eq!(ok.validate(), Ok(()), "{ok:?}");
        }
        assert!(
            mouse("x1", "press", "")
                .validate()
                .unwrap_err()
                .contains("button")
        );
        assert!(
            mouse("left", "up", "")
                .validate()
                .unwrap_err()
                .contains("action")
        );
        assert!(
            mouse("wheel", "press", "")
                .validate()
                .unwrap_err()
                .contains("action")
        );
        assert!(
            mouse("left", "press", "X")
                .validate()
                .unwrap_err()
                .contains("modifier")
        );
    }

    #[test]
    fn rejects_invalid_requests_before_needing_neovim() {
        let editor = Editor::default();
        assert!(
            editor
                .resize(0, 24)
                .unwrap_err()
                .contains("invalid grid size")
        );
        assert!(
            editor
                .mouse(&mouse("x", "press", ""))
                .unwrap_err()
                .contains("button")
        );
    }

    #[test]
    fn mouse_input_deserializes_from_frontend() {
        let event: MouseInput = serde_json::from_str(
            r#"{"button":"wheel","action":"up","modifier":"","row":3,"col":4}"#,
        )
        .unwrap();
        assert_eq!(event.button, "wheel");
        assert_eq!((event.row, event.col), (3, 4));
    }

    #[tokio::test]
    async fn input_reaches_neovim_and_comes_back_as_frames() {
        let home = tempfile::tempdir().unwrap();
        let editor = Arc::new(Editor::default());
        let target = Arc::clone(&editor);
        let handler = RedrawHandler::new(Arc::new(move |f| target.send_frame(&f)));
        editor.set_grid(Some(handler.grid()));
        let (status, session) = launch(input(home.path(), home.path()), handler).await;
        assert!(matches!(status, EditorStatus::Ready { .. }), "{status:?}");
        editor.set_session(session).await;
        let (sink, received) = recording_sink();
        editor.attach(sink).unwrap();
        editor.input("ihi<Esc>").unwrap();
        editor.resize(100, 30).unwrap();
        editor.mouse(&mouse("left", "press", "")).unwrap();
        editor.mouse(&mouse("left", "release", "")).unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let shown = received.lock().unwrap().iter().any(|f| {
                f.rows.iter().any(|r| {
                    r.row == 0
                        && r.runs
                            .iter()
                            .flat_map(|run| &run.cells)
                            .take(2)
                            .cloned()
                            .collect::<String>()
                            == "hi"
                })
            });
            let resized = received
                .lock()
                .unwrap()
                .iter()
                .any(|f| f.width == 100 && f.height == 30);
            if shown && resized {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "typed text never arrived"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        editor.set_session(None).await;
    }

    #[tokio::test]
    async fn pasted_text_is_inserted_as_is_between_typed_keys() {
        let home = tempfile::tempdir().unwrap();
        let editor = Editor::default();
        let (status, session) = launch(input(home.path(), home.path()), quiet()).await;
        assert!(matches!(status, EditorStatus::Ready { .. }), "{status:?}");
        editor.set_session(session).await;
        // Typed, the second line would get auto-indented on top of its own indent.
        editor.input("i").unwrap();
        editor
            .paste(Pasted::Text("  a\r\n  b <lt>x>".into()))
            .unwrap();
        editor.input("!<Esc>").unwrap();

        let nvim = editor.nvim().await.unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let lines = nvim
                .get_current_buf()
                .await
                .unwrap()
                .get_lines(0, -1, false)
                .await
                .unwrap();
            if lines == ["  a", "  b <lt>x>!"] {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "paste never arrived: {lines:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        editor.set_session(None).await;
    }

    #[test]
    fn status_serializes_for_frontend() {
        let ready = EditorStatus::Ready {
            version: "0.13.0".into(),
            nvim_path: "/usr/bin/nvim".into(),
            cwd: "~/w".into(),
            querymoon_flag: Some(true),
        };
        let json = serde_json::to_value(&ready).unwrap();
        assert_eq!(json["state"], "ready");
        assert_eq!(json["nvimPath"], "/usr/bin/nvim");
        assert_eq!(json["querymoonFlag"], true);
        assert_eq!(
            serde_json::to_value(EditorStatus::Starting).unwrap()["state"],
            "starting"
        );
        let failed = serde_json::to_value(EditorStatus::Failed {
            message: "m".into(),
        })
        .unwrap();
        assert_eq!(failed["state"], "failed");
        assert_eq!(failed["message"], "m");
    }

    #[tokio::test]
    async fn launches_system_nvim_in_working_dir() {
        let home = tempfile::tempdir().unwrap();
        let work = home.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let (status, session) = launch(input(&work, home.path()), quiet()).await;
        let EditorStatus::Ready {
            version,
            cwd,
            querymoon_flag,
            ..
        } = status
        else {
            panic!("expected Ready, got {status:?}");
        };
        assert!(version.starts_with("0.") || version.starts_with('1'));
        assert_eq!(querymoon_flag, Some(true));
        // Displayed relative to the (temporary) home.
        assert!(cwd.ends_with("work"), "{cwd}");
        let mut session = session.expect("session");
        session.kill().await;
    }

    #[tokio::test]
    async fn missing_configured_nvim_fails() {
        let home = tempfile::tempdir().unwrap();
        let mut i = input(home.path(), home.path());
        i.configured_nvim = Some("~/nope/nvim".into());
        let (status, session) = launch(i, quiet()).await;
        let EditorStatus::Failed { message } = status else {
            panic!("expected Failed, got {status:?}");
        };
        assert!(message.contains("nope/nvim"), "{message}");
        assert!(session.is_none());
    }

    #[tokio::test]
    async fn unusable_nvim_fails_with_path_in_message() {
        // An existing binary that is not Neovim. (Writing a fake script and
        // executing it right away races with parallel tests: ETXTBSY.)
        let home = tempfile::tempdir().unwrap();
        let mut i = input(home.path(), home.path());
        i.configured_nvim = Some("/usr/bin/true".into());
        let (status, session) = launch(i, quiet()).await;
        let EditorStatus::Failed { message } = status else {
            panic!("expected Failed, got {status:?}");
        };
        assert!(message.starts_with("/usr/bin/true: "), "{message}");
        assert!(message.contains("unrecognised output"), "{message}");
        assert!(session.is_none());
    }

    #[tokio::test]
    async fn spawn_failure_in_missing_working_dir_fails() {
        let home = tempfile::tempdir().unwrap();
        let (status, session) =
            launch(input(&home.path().join("missing"), home.path()), quiet()).await;
        assert!(
            matches!(&status, EditorStatus::Failed { message } if message.starts_with("cannot start nvim")),
            "{status:?}"
        );
        assert!(session.is_none());
    }

    #[tokio::test]
    async fn editor_state_tracks_status_and_session() {
        let editor = Editor::default();
        assert_eq!(editor.status(), EditorStatus::Starting);
        let failed = EditorStatus::Failed {
            message: "x".into(),
        };
        assert_eq!(editor.set_status(failed.clone()), failed);
        assert_eq!(editor.status(), failed);
        assert!(!editor.has_session().await);

        let home = tempfile::tempdir().unwrap();
        let (_, first) = launch(input(home.path(), home.path()), quiet()).await;
        let first_pid = first.as_ref().and_then(Session::pid).expect("pid");
        editor.set_session(first).await;
        assert!(editor.has_session().await);
        // Replacing kills the previous process.
        editor.set_session(None).await;
        assert!(!editor.has_session().await);
        // On Linux the process entry disappears once killed and reaped.
        assert!(!Path::new(&format!("/proc/{first_pid}")).exists());
    }

    type Statuses = Arc<Mutex<Vec<EditorStatus>>>;

    fn configured(home: &Path) -> (Arc<Editor>, Statuses) {
        let editor = Arc::new(Editor::default());
        let statuses: Statuses = Arc::default();
        let record = Arc::clone(&statuses);
        editor.configure(
            input(home, home),
            Arc::new(move |s| record.lock().unwrap().push(s.clone())),
        );
        (editor, statuses)
    }

    async fn wait_until(statuses: &Statuses, what: &str, pred: impl Fn(&EditorStatus) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !statuses.lock().unwrap().iter().any(&pred) {
            assert!(
                std::time::Instant::now() < deadline,
                "never saw {what}; got {:?}",
                statuses.lock().unwrap()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    fn is_ready(s: &EditorStatus) -> bool {
        matches!(s, EditorStatus::Ready { .. })
    }

    #[tokio::test]
    async fn failed_start_includes_log_path() {
        use tracing_subscriber::prelude::*;
        let home = tempfile::tempdir().unwrap();
        let log = crate::logging::AppLog::new(home.path());
        let path = log.path().unwrap().display().to_string();
        let _guard =
            tracing::subscriber::set_default(tracing_subscriber::registry().with(log.clone()));
        let editor = Arc::new(Editor::with_log(log));
        let mut launch = input(home.path(), home.path());
        launch.configured_nvim = Some("/nope/nvim".into());
        editor.configure(launch, Arc::new(|_| {}));
        editor.start().await.unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("editor failed to start") && text.contains("nope/nvim"),
            "{text}"
        );
        assert!(editor.open_log().await.unwrap_err().contains(&path));
        assert!(matches!(editor.status(), EditorStatus::Failed { message }
            if message.contains(&path) && message.contains("nope/nvim")));
    }

    #[tokio::test]
    async fn log_command_opens_readonly_and_clears_counts() {
        use tracing_subscriber::prelude::*;
        let home = tempfile::tempdir().unwrap();
        let log = crate::logging::AppLog::new(home.path());
        let subscriber = tracing_subscriber::registry().with(log.clone());
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(target: "querymoon_lib", "startup warning");
        });
        let editor = Arc::new(Editor::with_log(log.clone()));
        editor.configure(input(home.path(), home.path()), Arc::new(|_| {}));
        editor.start().await.unwrap();
        let nvim = editor.nvim().await.unwrap();
        let mut counts = log.subscribe();
        assert_eq!(log.counts().warnings, 1);
        nvim.command("QuerymoonLog").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), counts.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(log.counts().warnings, 0);
        let check = r"
local line = vim.fn.getline(1)
local col = line:find('WARN')
return vim.bo.readonly and not vim.bo.modifiable and vim.bo.filetype == 'log'
  and line:match('^%d%d:%d%d:%d%d WARN  startup warning$') and col == 10
  and vim.fn.synID(1, col, 1) ~= 0
";
        assert_eq!(
            nvim.exec_lua(check, vec![]).await.unwrap().as_bool(),
            Some(true)
        );
        editor.open_log().await.unwrap();
    }

    #[tokio::test]
    async fn settings_command_asks_the_app() {
        let home = tempfile::tempdir().unwrap();
        let editor = Arc::new(Editor::default());
        let (sent, mut asked) = tokio::sync::mpsc::unbounded_channel();
        editor.on_open_settings(Arc::new(move || sent.send(()).unwrap()));
        editor.configure(input(home.path(), home.path()), Arc::new(|_| {}));
        editor.start().await.unwrap();
        let nvim = editor.nvim().await.unwrap();
        nvim.command("QuerymoonSettings").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), asked.recv())
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn start_requires_configuration() {
        let editor = Arc::new(Editor::default());
        assert_eq!(editor.start().await, Err(NOT_CONFIGURED.to_owned()));
    }

    #[tokio::test]
    async fn quit_is_reported_as_clean_exit_and_restart_works() {
        let home = tempfile::tempdir().unwrap();
        let (editor, statuses) = configured(home.path());
        editor.start().await.unwrap();
        assert_eq!(statuses.lock().unwrap()[0], EditorStatus::Starting);
        assert!(is_ready(&editor.status()));

        let _ = editor.input("<Esc>:qa!<CR>");
        wait_until(&statuses, "clean exit", |s| {
            matches!(s, EditorStatus::Exited { crashed: false, .. })
        })
        .await;
        assert!(!editor.has_session().await);
        assert_eq!(
            editor.status(),
            EditorStatus::Exited {
                message: "Neovim exited normally.".into(),
                crashed: false,
            }
        );

        statuses.lock().unwrap().clear();
        editor.start().await.unwrap();
        assert!(is_ready(&editor.status()));
        assert!(editor.has_session().await);
        editor.set_session(None).await;
    }

    #[tokio::test]
    async fn crash_is_reported() {
        let home = tempfile::tempdir().unwrap();
        let (editor, statuses) = configured(home.path());
        editor.start().await.unwrap();
        let pid = editor
            .session
            .lock()
            .await
            .as_ref()
            .and_then(Session::pid)
            .unwrap();
        std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .unwrap();
        wait_until(&statuses, "crash", |s| {
            matches!(s, EditorStatus::Exited { crashed: true, message } if message.contains("signal 9"))
        })
        .await;
    }

    #[tokio::test]
    async fn restarting_a_running_editor_does_not_report_the_old_exit() {
        let home = tempfile::tempdir().unwrap();
        let (editor, statuses) = configured(home.path());
        editor.start().await.unwrap();
        editor.start().await.unwrap();
        // Give the old session's exit watcher time to fire.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let seen = statuses.lock().unwrap().clone();
        assert!(
            !seen
                .iter()
                .any(|s| matches!(s, EditorStatus::Exited { .. })),
            "{seen:?}"
        );
        assert!(is_ready(&editor.status()));
        editor.set_session(None).await;
    }

    #[tokio::test]
    async fn save_and_quit_without_neovim_allows_closing() {
        let editor = Editor::default();
        assert_eq!(editor.save_and_quit().await, QuitOutcome::NotRunning);
    }

    /// A config that prints more than fits: Neovim waits at "-- More --" (#126).
    fn more_prompt_config(home: &Path) {
        let dir = home.join("config/nvim");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("init.lua"),
            r#"for i = 1, 200 do print("line " .. i) end"#,
        )
        .unwrap();
    }

    fn is_prompt(s: &EditorStatus) -> bool {
        *s == EditorStatus::Prompt
    }

    #[tokio::test]
    async fn a_startup_prompt_shows_the_editor_until_it_is_answered() {
        let home = tempfile::tempdir().unwrap();
        more_prompt_config(home.path());
        let (editor, statuses) = configured(home.path());
        let starting = tokio::spawn({
            let editor = Arc::clone(&editor);
            async move { editor.start().await }
        });
        wait_until(&statuses, "the prompt", is_prompt).await;
        assert!(!starting.is_finished());
        // Neither a second start nor a restart replaces the starting Neovim.
        assert_eq!(editor.start().await, Err(ALREADY_STARTING.to_owned()));

        // The user answers in the editor: to the end of the messages, ENTER.
        editor.input("G<CR>").unwrap();
        wait_until(&statuses, "ready", is_ready).await;
        starting.await.unwrap().unwrap();
        assert!(matches!(
            editor.status(),
            EditorStatus::Ready {
                querymoon_flag: Some(true),
                ..
            }
        ));
        let seen = statuses.lock().unwrap().clone();
        assert_eq!(
            seen.iter().filter(|s| is_prompt(s)).count(),
            1,
            "reported once: {seen:?}"
        );
        editor.set_session(None).await;
    }

    #[tokio::test]
    async fn a_busy_config_still_gets_the_plugin_after_startup_gave_up_waiting() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("config/nvim");
        std::fs::create_dir_all(&dir).unwrap();
        // Busy without a prompt for longer than both startup waits.
        std::fs::write(dir.join("init.lua"), "vim.uv.sleep(1500)").unwrap();
        let runtime = home.path().join("runtime");
        querymoon_nvim::runtime::write(&runtime).unwrap();
        let mut launch_input = input(home.path(), home.path());
        launch_input.plugin = Some(PluginSetup {
            runtime,
            socket: home.path().join("lsp.sock"),
            keymaps: Vec::new(),
            icon_fonts: Arc::new(crate::fonts::IconFonts::known(Vec::new())),
        });
        let timeout = std::time::Duration::from_millis(200);
        let (status, session) = launch_with(launch_input, quiet(), timeout).await;
        let mut session = session.unwrap();
        // Ready without waiting for Neovim: its state is unknown.
        assert!(
            matches!(
                status,
                EditorStatus::Ready {
                    querymoon_flag: None,
                    ..
                }
            ),
            "{status:?}"
        );
        // The attach still completes once Neovim answers: the plugin's
        // autocommands exist.
        let attached = "local ok, cmds = pcall(vim.api.nvim_get_autocmds, { group = 'querymoon' }) \
                        return ok and #cmds > 0 and vim.fn.exists(':QuerymoonLog') == 2 \
                        and vim.fn.exists(':QuerymoonSettings') == 2";
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while session
            .nvim
            .exec_lua(attached, vec![])
            .await
            .unwrap()
            .as_bool()
            != Some(true)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "plugin never attached"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        session.kill().await;
    }

    #[test]
    fn a_startup_prompt_never_replaces_another_status() {
        let editor = Editor::default();
        let statuses: Statuses = Arc::default();
        let record = Arc::clone(&statuses);
        editor.configure(
            input(Path::new("/w"), Path::new("/h")),
            Arc::new(move |s| record.lock().unwrap().push(s.clone())),
        );
        editor.generation.store(2, Ordering::SeqCst);
        let exited = EditorStatus::Exited {
            message: "Neovim was killed by signal 9.".into(),
            crashed: true,
        };
        editor.set_status(exited.clone());
        editor.on_startup_prompt(2);
        assert_eq!(editor.status(), exited);
        // Nor does a replaced start's prompt count.
        editor.set_status(EditorStatus::Starting);
        editor.on_startup_prompt(1);
        assert_eq!(editor.status(), EditorStatus::Starting);
        assert!(statuses.lock().unwrap().is_empty());

        editor.on_startup_prompt(2);
        editor.on_startup_prompt(2);
        assert_eq!(editor.status(), EditorStatus::Prompt);
        assert_eq!(*statuses.lock().unwrap(), [EditorStatus::Prompt]);
    }

    #[tokio::test]
    async fn neovim_ending_at_a_startup_prompt_is_reported_and_restart_works() {
        let home = tempfile::tempdir().unwrap();
        more_prompt_config(home.path());
        let (editor, statuses) = configured(home.path());
        let starting = tokio::spawn({
            let editor = Arc::clone(&editor);
            async move { editor.start().await }
        });
        wait_until(&statuses, "the prompt", is_prompt).await;
        let pid = editor
            .session
            .lock()
            .await
            .as_ref()
            .and_then(Session::pid)
            .unwrap();
        std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .unwrap();
        starting.await.unwrap().unwrap();
        wait_until(&statuses, "crash", |s| {
            matches!(s, EditorStatus::Exited { crashed: true, .. })
        })
        .await;
        // Never ready afterwards (a Ready racing the exit comes before it).
        let last = statuses.lock().unwrap().last().cloned();
        assert!(
            matches!(last, Some(EditorStatus::Exited { .. })),
            "{last:?}"
        );
        assert!(matches!(editor.status(), EditorStatus::Exited { .. }));

        // Restarting works (and prompts again).
        let restarting = tokio::spawn({
            let editor = Arc::clone(&editor);
            async move { editor.start().await }
        });
        statuses.lock().unwrap().clear();
        wait_until(&statuses, "the prompt again", is_prompt).await;
        editor.input("G<CR>").unwrap();
        restarting.await.unwrap().unwrap();
        assert!(is_ready(&editor.status()));
        editor.set_session(None).await;
    }

    #[tokio::test]
    async fn save_and_quit_kills_a_neovim_that_does_not_answer() {
        let home = tempfile::tempdir().unwrap();
        let (editor, _) = configured(home.path());
        editor.start().await.unwrap();
        let pid = editor
            .session
            .lock()
            .await
            .as_ref()
            .and_then(Session::pid)
            .unwrap();
        let alive = || {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        // Neovim hangs (e.g. a plugin in an endless loop) and never answers.
        let nvim = editor.nvim().await.unwrap();
        let hang = tokio::spawn(async move { nvim.exec_lua("while true do end", vec![]).await });

        let outcome = editor.save_and_quit().await;
        let still_alive = alive();
        if still_alive {
            editor.set_session(None).await; // Do not leave it behind either way.
        }
        hang.abort();
        assert!(matches!(outcome, QuitOutcome::NoAnswer(_)), "{outcome:?}");
        // The app may close now; Neovim must not outlive it.
        assert!(!still_alive, "neovim {pid} still runs");
        assert!(!editor.has_session().await);
    }

    #[tokio::test]
    async fn restart_saves_first_and_refuses_to_discard_changes() {
        let home = tempfile::tempdir().unwrap();
        let (editor, _) = configured(home.path());
        editor.start().await.unwrap();
        let file = home.path().join("saved.sql");
        let nvim = editor.nvim().await.unwrap();
        let edit = format!(
            "vim.cmd.edit('{}') vim.api.nvim_buf_set_lines(0, 0, -1, false, {{ 'select 1;' }})",
            file.display()
        );
        nvim.exec_lua(&edit, vec![]).await.unwrap();
        nvim.exec_lua(
            "vim.cmd('enew') vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'x' })",
            vec![],
        )
        .await
        .unwrap();

        let err = editor.restart().await.unwrap_err();
        assert!(err.contains("has no file name"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "select 1;\n");
        assert!(is_ready(&editor.status()), "still running");

        nvim.command("bdelete!").await.unwrap();
        // Dismiss a "Press ENTER" prompt, should the message have needed one.
        nvim.input("<CR>").await.unwrap();
        editor.restart().await.unwrap();
        assert!(is_ready(&editor.status()));
        assert!(editor.has_session().await);
        editor.set_session(None).await;
    }

    #[tokio::test]
    async fn concurrent_starts_are_rejected() {
        let home = tempfile::tempdir().unwrap();
        let (editor, _) = configured(home.path());
        let (first, second) = tokio::join!(editor.start(), editor.start());
        assert_eq!(first, Ok(()));
        assert_eq!(second, Err(ALREADY_STARTING.to_owned()));
        editor.set_session(None).await;
    }

    #[test]
    fn exited_status_serializes_for_frontend() {
        let json = serde_json::to_value(EditorStatus::Exited {
            message: "Neovim exited normally.".into(),
            crashed: false,
        })
        .unwrap();
        assert_eq!(json["state"], "exited");
        assert_eq!(json["crashed"], false);
    }

    #[test]
    fn active_buffer_from_events() {
        let wd = Path::new("/w");
        let event = |path: &str, buftype: &str| PluginEvent::BufEnter {
            path: (!path.is_empty()).then(|| PathBuf::from(path)),
            buftype: buftype.into(),
            filetype: "sql".into(),
        };
        assert_eq!(
            ActiveBuffer::from_event(&event("/w/connections/pg/sql/a.sql", ""), wd),
            Some(ActiveBuffer {
                path: Some("/w/connections/pg/sql/a.sql".into()),
                connection_id: Some("pg".into()),
            })
        );
        assert_eq!(
            ActiveBuffer::from_event(&event("/tmp/x.sql", ""), wd),
            Some(ActiveBuffer {
                path: Some("/tmp/x.sql".into()),
                connection_id: None,
            })
        );
        assert_eq!(
            ActiveBuffer::from_event(&event("/w/connections/pg/sql/a.sql", "help"), wd),
            Some(ActiveBuffer::default())
        );
        assert_eq!(
            ActiveBuffer::from_event(&event("", ""), wd),
            Some(ActiveBuffer::default())
        );
        let theme = PluginEvent::Theme {
            background: "light".into(),
            groups: vec![("Normal".into(), Some(1), None)],
        };
        assert_eq!(ActiveBuffer::from_event(&theme, wd), None);
        let colors = colors_from_event(&theme).unwrap();
        assert_eq!(colors.scheme, crate::theme::Scheme::Light);
        assert_eq!(colors.groups["Normal"].fg, Some(1));
        assert!(colors_from_event(&event("", "")).is_none());
        let dark = PluginEvent::Theme {
            background: "dark".into(),
            groups: Vec::new(),
        };
        assert_eq!(
            colors_from_event(&dark).unwrap().scheme,
            crate::theme::Scheme::Dark
        );
    }

    /// Polls `check` until it returns `Some`, failing after 10 seconds.
    async fn wait_for<T>(what: &str, mut check: impl AsyncFnMut() -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            // A check that hangs (e.g. Neovim blocked in a prompt) cannot outlive
            // the deadline either.
            if let Ok(Some(value)) = tokio::time::timeout_at(deadline, check()).await {
                return value;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// The whole chain with real processes: keys typed in Neovim run SQL through
    /// the plugin, the language server and the executor on a real SQLite database;
    /// results arrive as events, failures as diagnostics in Neovim.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One scenario; splitting it restarts Neovim per step.
    async fn keymaps_and_commands_run_sql_end_to_end() {
        use crate::execution::{Execution, QueryEvent, StatementResult};
        use querymoon_db::driver::Outcome;

        let home = tempfile::tempdir().unwrap();
        let wd = home.path().join("work");
        let conn_dir = wd.join("connections/local");
        std::fs::create_dir_all(conn_dir.join("sql")).unwrap();
        std::fs::write(
            conn_dir.join("connection.toml"),
            "engine = \"sqlite\"\npath = \"local.db\"\n",
        )
        .unwrap();
        rusqlite::Connection::open(conn_dir.join("local.db"))
            .unwrap()
            .execute_batch("create table t (x int); insert into t values (1), (2);")
            .unwrap();
        let file = conn_dir.join("sql/run.sql");
        std::fs::write(&file, "select 1 as a;\nselect count(*) as n from t;\n").unwrap();

        let connections = Arc::new(crate::connections::Connections::new(
            querymoon_db::store::Store::new(&wd),
            home.path().to_path_buf(),
            Arc::new(querymoon_db::secrets::MemorySecrets::default()),
            Arc::new(|_| None),
        ));
        let events: Arc<Mutex<Vec<QueryEvent>>> = Arc::default();
        let record = Arc::clone(&events);
        let execution = Execution::new(
            connections,
            Arc::new(move |e| record.lock().unwrap().push(e)),
            100,
            None,
        )
        .shared();
        let runtime = crate::runtime_dir::RuntimeDir::create_in(home.path()).unwrap();
        let documents = querymoon_lsp::Documents::new(&wd);
        let _socket = querymoon_lsp::socket::LspSocket::bind(
            &runtime.socket(),
            querymoon_lsp::Context {
                documents: documents.clone(),
                executor: Arc::clone(&execution) as Arc<dyn querymoon_lsp::execute::Executor>,
                check_delay: std::time::Duration::from_millis(50),
                analysis: Arc::new(querymoon_lsp::analysis::tolerant::Tolerant),
            },
        )
        .unwrap();

        let editor = Arc::new(Editor::default());
        let mut launch_input = input(&wd, home.path());
        launch_input.plugin = Some(PluginSetup {
            runtime: runtime.runtime(),
            socket: runtime.socket(),
            keymaps: crate::config::Keymaps::default().enabled(),
            icon_fonts: Arc::new(crate::fonts::IconFonts::known(Vec::new())),
        });
        editor.configure(launch_input, Arc::new(|_| {}));
        editor.start().await.unwrap();
        editor.open_file(&file).await.unwrap();
        let lua = async |code: &str| {
            let session = editor.session.lock().await;
            session
                .as_ref()
                .unwrap()
                .nvim
                .exec_lua(code, vec![])
                .await
                .unwrap()
        };
        wait_for("the client to attach", async || {
            (lua("return vim.b.querymoon_connection").await.as_str() == Some("local")).then_some(())
        })
        .await;

        // Rows of the last finished statement, as text.
        let last_rows = |events: &[QueryEvent]| {
            events.iter().rev().find_map(|e| match e {
                QueryEvent::StatementFinished {
                    result:
                        StatementResult::Ok {
                            outcome: Outcome::Rows { page, .. },
                            ..
                        },
                    ..
                } => Some(page.rows.clone()),
                _ => None,
            })
        };
        let finished_runs = |events: &[QueryEvent]| {
            events
                .iter()
                .filter(|e| matches!(e, QueryEvent::RunFinished { .. }))
                .count()
        };

        // Normal-mode keymap: the statement under the cursor (line 1).
        editor.input("<C-CR>").unwrap();
        wait_for("the first run", async || {
            (finished_runs(&events.lock().unwrap()) == 1).then_some(())
        })
        .await;
        assert_eq!(
            last_rows(&events.lock().unwrap()),
            Some(vec![vec![Some("1".to_owned())]])
        );

        // Second line.
        editor.input("j<C-CR>").unwrap();
        wait_for("the second run", async || {
            (finished_runs(&events.lock().unwrap()) == 2).then_some(())
        })
        .await;
        assert_eq!(
            last_rows(&events.lock().unwrap()),
            Some(vec![vec![Some("2".to_owned())]])
        );

        // Visual-mode keymap over both lines, then the file command: two statements each.
        editor.input("ggVj<C-CR>").unwrap();
        wait_for("the selection run", async || {
            (finished_runs(&events.lock().unwrap()) == 3).then_some(())
        })
        .await;
        editor.input(":QuerymoonRunFile<CR>").unwrap();
        wait_for("the file run", async || {
            (finished_runs(&events.lock().unwrap()) == 4).then_some(())
        })
        .await;
        let statements: Vec<usize> = events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                QueryEvent::RunStarted {
                    statements,
                    path,
                    connection_id,
                    ..
                } => {
                    assert_eq!(connection_id, "local");
                    assert!(path.as_ref().unwrap().ends_with("run.sql"));
                    Some(statements.len())
                }
                _ => None,
            })
            .collect();
        assert_eq!(statements, [1, 1, 2, 2]);
        // Both statements of the file run show as done in the sign column.
        wait_for("the run signs", async || {
            let signs = lua("local s = {} \
                 for _, sign in ipairs(require('querymoon.signs')._signs(0)) do \
                   table.insert(s, sign[1] .. ':' .. sign[4]) \
                 end \
                 return table.concat(s, ' ')")
            .await;
            (signs.as_str() == Some("0:ok 1:ok")).then_some(())
        })
        .await;

        editor.input("ggV<C-F5>").unwrap();
        wait_for("the selected statement's execution plan", async || {
            events.lock().unwrap().iter().any(|e|matches!(e,QueryEvent::StatementFinished{result:StatementResult::Plan{plan},..} if plan.raw.contains("SCAN"))).then_some(())
        }).await;

        // Live check while typing, without running: an unknown column is a warning.
        let runs_before = finished_runs(&events.lock().unwrap());
        lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'select nope from t;' })").await;
        let live = wait_for("the live diagnostic", async || {
            let found = lua("local d = vim.diagnostic.get(0)[1]; \
                 return d and (d.severity .. ':' .. d.message) or nil")
            .await;
            found.as_str().map(str::to_owned)
        })
        .await;
        assert!(live.starts_with("2:"), "a warning: {live}");
        assert!(live.contains("no such column"), "{live}");
        assert_eq!(
            finished_runs(&events.lock().unwrap()),
            runs_before,
            "nothing ran"
        );

        // A failing statement becomes a diagnostic at the offending token.
        lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'select * frm t;' })").await;
        editor.input("gg<C-CR>").unwrap();
        wait_for("the failing run", async || {
            (finished_runs(&events.lock().unwrap()) == runs_before + 1).then_some(())
        })
        .await;
        let diagnostic = wait_for("the diagnostic", async || {
            let found = lua(
                "local d = vim.diagnostic.get(0)[1]; \
                 return d and (d.source .. ':' .. d.lnum .. ':' .. d.col .. ':' .. d.message) or nil",
            )
            .await;
            found
                .as_str()
                .filter(|d| d.contains("syntax error"))
                .map(str::to_owned)
        })
        .await;
        assert!(diagnostic.starts_with("querymoon:0:9:"), "{diagnostic}");
        assert!(diagnostic.contains("syntax error"), "{diagnostic}");

        // Completion, hover and definition through Neovim's own LSP client.
        lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'select q. from t q;' })").await;
        let request = |method: &str, character: u32| {
            format!(
                "local client = vim.lsp.get_clients({{ bufnr = 0, name = 'querymoon' }})[1]; \
                 local params = {{ textDocument = {{ uri = vim.uri_from_bufnr(0) }}, \
                                   position = {{ line = 0, character = {character} }} }}; \
                 local response = client:request_sync('{method}', params, 5000, 0); \
                 return vim.json.encode(response and response.result or vim.NIL)"
            )
        };
        let completion = wait_for("completion", async || {
            let result = lua(&request("textDocument/completion", 9)).await;
            result
                .as_str()
                .filter(|r| r.contains("\"label\":\"x\""))
                .map(str::to_owned)
        })
        .await;
        assert!(
            completion.contains("\"detail\":\"int · q\""),
            "{completion}"
        );
        let hover = lua(&request("textDocument/hover", 15)).await;
        assert!(
            hover
                .as_str()
                .unwrap_or_default()
                .contains("**main.t** · table"),
            "{hover}"
        );

        // Transactions: auto-commit off by command, roll back by keymap, commit
        // by command.
        let local = querymoon_db::config::ConnectionId::new("local").unwrap();
        let transaction = || execution.session_state(&local).transaction;
        editor.input(":QuerymoonAutoCommit<CR>").unwrap();
        wait_for("auto-commit off", async || {
            (!execution.session_state(&local).auto_commit).then_some(())
        })
        .await;
        lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'delete from t where true;' })").await;
        let runs_before = finished_runs(&events.lock().unwrap());
        editor.input("gg<C-CR>").unwrap();
        wait_for("the delete", async || {
            (finished_runs(&events.lock().unwrap()) == runs_before + 1).then_some(())
        })
        .await;
        wait_for("the open transaction", async || {
            (transaction() == querymoon_db::driver::TransactionState::Active).then_some(())
        })
        .await;
        editor.input("<C-F4>").unwrap();
        wait_for("the rollback", async || {
            (transaction() == querymoon_db::driver::TransactionState::Idle).then_some(())
        })
        .await;
        editor.input("gg<C-CR>").unwrap();
        wait_for("the transaction of the second delete", async || {
            (transaction() == querymoon_db::driver::TransactionState::Active).then_some(())
        })
        .await;
        editor.input(":QuerymoonCommit<CR>").unwrap();
        wait_for("the commit", async || {
            (transaction() == querymoon_db::driver::TransactionState::Idle).then_some(())
        })
        .await;
        let left = rusqlite::Connection::open(conn_dir.join("local.db"))
            .unwrap()
            .query_row("select count(*) from t", [], |row| row.get::<_, i64>(0))
            .unwrap();
        assert_eq!(left, 0, "committed");
        editor.set_session(None).await;
    }

    /// An executor that runs nothing (these tests only need the language server).
    struct NoExecutor;

    impl querymoon_lsp::execute::Executor for NoExecutor {
        fn dialect(
            &self,
            _: &querymoon_db::config::ConnectionId,
        ) -> Result<querymoon_db::split::Dialect, String> {
            Err("no execution in this test".into())
        }

        fn write_check(
            &self,
            _: &querymoon_db::config::ConnectionId,
        ) -> Result<querymoon_lsp::execute::WriteCheck, String> {
            Err("no execution in this test".into())
        }

        fn run(
            &self,
            _: querymoon_lsp::execute::RunRequest,
            _: querymoon_lsp::execute::ProgressSink,
        ) -> querymoon_lsp::execute::BoxFuture<'_, querymoon_lsp::execute::RunOutcome> {
            Box::pin(async { querymoon_lsp::execute::RunOutcome::Rejected("no".into()) })
        }

        fn cancel(
            &self,
            _: &querymoon_db::config::ConnectionId,
        ) -> querymoon_lsp::execute::BoxFuture<'_, ()> {
            Box::pin(async {})
        }

        fn transaction(
            &self,
            _: &querymoon_db::config::ConnectionId,
            _: querymoon_lsp::execute::TransactionAction,
        ) -> querymoon_lsp::execute::BoxFuture<'_, Result<String, String>> {
            Box::pin(async { Err("no transactions in this test".to_owned()) })
        }

        fn catalog(
            &self,
            _: &querymoon_db::config::ConnectionId,
        ) -> querymoon_lsp::execute::BoxFuture<
            '_,
            Result<Arc<querymoon_db::driver::catalog::Catalog>, String>,
        > {
            Box::pin(async { Err("no catalog in this test".to_owned()) })
        }

        fn reveal(&self, _: &querymoon_db::config::ConnectionId, _: &str, _: &str) {}

        /// Edits 1 apply; others conflict.
        fn apply_edits(
            &self,
            id: u64,
        ) -> querymoon_lsp::execute::BoxFuture<'_, Result<String, String>> {
            Box::pin(async move {
                if id == 1 {
                    Ok(format!("applied {id}"))
                } else {
                    Err(format!("conflict {id}"))
                }
            })
        }

        fn abort_edits(
            &self,
            id: u64,
        ) -> querymoon_lsp::execute::BoxFuture<'_, Result<String, String>> {
            Box::pin(async move { Ok(format!("aborted {id}")) })
        }

        fn check(
            &self,
            _: &querymoon_db::config::ConnectionId,
            _: Vec<String>,
        ) -> querymoon_lsp::execute::BoxFuture<
            '_,
            Result<
                Vec<Option<querymoon_lsp::execute::Problem>>,
                querymoon_lsp::execute::CheckUnavailable,
            >,
        > {
            Box::pin(async { Err(querymoon_lsp::execute::CheckUnavailable { notice: None }) })
        }
    }

    fn test_context(documents: &querymoon_lsp::Documents) -> querymoon_lsp::Context {
        querymoon_lsp::Context::new(documents.clone(), Arc::new(NoExecutor))
    }

    #[tokio::test]
    async fn sql_files_attach_the_language_server_and_report_their_connection() {
        let home = tempfile::tempdir().unwrap();
        let wd = home.path().join("work");
        let sql_dir = wd.join("connections/local/sql");
        std::fs::create_dir_all(&sql_dir).unwrap();
        let file = sql_dir.join("report.sql");
        std::fs::write(&file, "select 1;").unwrap();

        let runtime = crate::runtime_dir::RuntimeDir::create_in(home.path()).unwrap();
        let documents = querymoon_lsp::Documents::new(&wd);
        let _socket =
            querymoon_lsp::socket::LspSocket::bind(&runtime.socket(), test_context(&documents))
                .unwrap();

        let editor = Arc::new(Editor::default());
        let mut launch_input = input(&wd, home.path());
        launch_input.plugin = Some(PluginSetup {
            runtime: runtime.runtime(),
            socket: runtime.socket(),
            keymaps: Vec::new(),
            icon_fonts: Arc::new(crate::fonts::IconFonts::known(Vec::new())),
        });
        editor.configure(launch_input, Arc::new(|_| {}));
        let buffers: Arc<Mutex<Vec<ActiveBuffer>>> = Arc::default();
        let record = Arc::clone(&buffers);
        editor.on_active_buffer(Arc::new(move |b| record.lock().unwrap().push(b.clone())));
        editor.start().await.unwrap();
        assert!(matches!(editor.status(), EditorStatus::Ready { .. }));

        editor.open_file(&file).await.unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let seen = buffers
                .lock()
                .unwrap()
                .iter()
                .any(|b| b.connection_id.as_deref() == Some("local"));
            let opened = documents.len() == 1;
            if seen && opened {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no LSP document / active buffer: docs={} buffers={:?}",
                documents.len(),
                buffers.lock().unwrap()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            editor.active_buffer().connection_id.as_deref(),
            Some("local")
        );

        // The plugin stored the binding in the buffer for statuslines.
        let session = editor.session.lock().await;
        let nvim = &session.as_ref().unwrap().nvim;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let value = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                nvim.exec_lua("return vim.b.querymoon_connection", vec![]),
            )
            .await
            .expect("neovim answers")
            .unwrap();
            if value.as_str() == Some("local") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "b:querymoon_connection = {value}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        drop(session);
        editor.set_session(None).await;
    }

    /// Renaming and deleting SQL files from the tree, with real processes: the
    /// buffer follows a rename (unsaved changes kept, writable, the language
    /// server moved to the new document) and is wiped when the file is deleted.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One scenario; splitting it restarts Neovim per step.
    async fn renamed_and_deleted_files_take_their_buffers_along() {
        let home = tempfile::tempdir().unwrap();
        let wd = home.path().join("work");
        let sql_dir = wd.join("connections/local/sql");
        std::fs::create_dir_all(&sql_dir).unwrap();
        std::fs::write(sql_dir.join("a.sql"), "select 1;\n").unwrap();
        std::fs::write(sql_dir.join("other.sql"), "select 2;\n").unwrap();

        let runtime = crate::runtime_dir::RuntimeDir::create_in(home.path()).unwrap();
        let documents = querymoon_lsp::Documents::new(&wd);
        let _socket =
            querymoon_lsp::socket::LspSocket::bind(&runtime.socket(), test_context(&documents))
                .unwrap();
        let editor = Arc::new(Editor::default());
        let mut launch_input = input(&wd, home.path());
        launch_input.plugin = Some(PluginSetup {
            runtime: runtime.runtime(),
            socket: runtime.socket(),
            keymaps: Vec::new(),
            icon_fonts: Arc::new(crate::fonts::IconFonts::known(Vec::new())),
        });
        editor.configure(launch_input, Arc::new(|_| {}));
        let buffers: Arc<Mutex<Vec<ActiveBuffer>>> = Arc::default();
        let record = Arc::clone(&buffers);
        editor.on_active_buffer(Arc::new(move |b| record.lock().unwrap().push(b.clone())));
        editor.start().await.unwrap();

        let uri = |p: &Path| format!("file://{}", p.display());
        let wait_for_documents = async |expected: &[&Path]| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let all_open = expected.iter().all(|p| documents.get(&uri(p)).is_some());
                if all_open && documents.len() == expected.len() {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "documents never became {expected:?}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        let nvim = editor.nvim().await.unwrap();
        let lua = async |code: &str| nvim.exec_lua(code, vec![]).await.unwrap();

        // Nothing open: a rename or delete has nothing to follow.
        let other = crate::sql_files::existing(&sql_dir, "other.sql").unwrap();
        assert!(!editor.file_modified(&other).await.unwrap());
        editor.file_deleted(&other).await.unwrap();
        editor.file_renamed(&other, &other).await.unwrap();

        // `other.sql` is the alternate buffer of `a.sql`'s window.
        editor.open_file(&other).await.unwrap();
        let a = crate::sql_files::existing(&sql_dir, "a.sql").unwrap();
        editor.open_file(&a).await.unwrap();
        wait_for_documents(&[&a, &other]).await;
        assert!(!editor.file_modified(&a).await.unwrap());

        // Unsaved changes survive the rename and are still unsaved.
        lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'select 42;' })").await;
        assert!(editor.file_modified(&a).await.unwrap());
        let (old, renamed) = crate::sql_files::rename(&sql_dir, "a.sql", "b").unwrap();
        editor.file_renamed(&old, &renamed).await.unwrap();
        wait_for_documents(&[&renamed, &other]).await;
        wait_for_lua(
            &nvim,
            &format!(
                "return vim.api.nvim_buf_get_name(0) == '{}' and vim.bo.modified",
                renamed.display()
            ),
        )
        .await;
        // The unsaved text reaches the server (changes are sent debounced).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while documents.get(&uri(&renamed)).map(|d| d.text).as_deref() != Some("select 42;\n") {
            assert!(
                std::time::Instant::now() < deadline,
                "unsaved text not sent"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            lua("return vim.fn.bufnr('a.sql')").await.as_i64(),
            Some(-1),
            "no buffer keeps the old name"
        );
        // Written to the new name without `!`.
        lua("vim.cmd('silent write')").await;
        assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "select 42;\n");
        assert!(!old.exists());
        // The header saw the new name.
        let seen = |name: &str| {
            buffers
                .lock()
                .unwrap()
                .iter()
                .any(|b| b.path.as_deref().is_some_and(|p| p.ends_with(name)))
        };
        assert!(seen("b.sql"));

        // An unmodified buffer follows too, also when it is not the current one.
        let (old, renamed_other) =
            crate::sql_files::rename(&sql_dir, "other.sql", "third").unwrap();
        editor.file_renamed(&old, &renamed_other).await.unwrap();
        wait_for_documents(&[&renamed, &renamed_other]).await;
        wait_for_lua(
            &nvim,
            &format!(
                "return vim.fn.bufnr('{}') > 0 and vim.fn.bufnr('other.sql') == -1",
                renamed_other.display()
            ),
        )
        .await;

        // An unloaded buffer follows too and can be written once loaded again.
        lua("vim.cmd('bunload third.sql')").await;
        wait_for_documents(&[&renamed]).await;
        let (old, renamed_other) =
            crate::sql_files::rename(&sql_dir, "third.sql", "fourth").unwrap();
        editor.file_renamed(&old, &renamed_other).await.unwrap();
        wait_for_lua(
            &nvim,
            &format!(
                "local b = vim.fn.bufnr('{}') \
                 return b > 0 and not vim.api.nvim_buf_is_loaded(b) and vim.bo[b].buflisted \
                 and vim.fn.bufnr('third.sql') == -1",
                renamed_other.display()
            ),
        )
        .await;
        lua("vim.cmd('buffer fourth.sql') vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'select 4;' }) vim.cmd('silent write')").await;
        assert_eq!(
            std::fs::read_to_string(&renamed_other).unwrap(),
            "select 4;\n"
        );
        wait_for_documents(&[&renamed, &renamed_other]).await;

        // Deleting the current file shows the alternate buffer and closes the
        // document, even with unsaved changes.
        lua("vim.cmd('buffer b.sql') vim.cmd('buffer fourth.sql') vim.cmd('buffer b.sql')").await;
        lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'unsaved' })").await;
        assert!(editor.file_modified(&renamed).await.unwrap());
        let deleted = crate::sql_files::delete(&sql_dir, "b.sql").unwrap();
        editor.file_deleted(&deleted).await.unwrap();
        wait_for_documents(&[&renamed_other]).await;
        wait_for_lua(
            &nvim,
            &format!(
                "return vim.api.nvim_buf_get_name(0) == '{}' and vim.fn.bufnr('b.sql') == -1",
                renamed_other.display()
            ),
        )
        .await;

        // Deleting the last file leaves the welcome page.
        let deleted = crate::sql_files::delete(&sql_dir, "fourth.sql").unwrap();
        editor.file_deleted(&deleted).await.unwrap();
        wait_for_documents(&[]).await;
        wait_for_lua(&nvim, "return vim.bo.filetype == 'querymoon_welcome'").await;
        let messages = lua("return vim.fn.execute('messages')").await;
        let messages = messages.as_str().unwrap_or_default();
        assert!(
            !messages.contains("querymoon:") && !messages.contains("E1"),
            "{messages}"
        );
        drop(nvim);
        editor.set_session(None).await;
    }

    /// Evaluates Lua until it returns true (or fails after a while).
    async fn wait_for_lua(nvim: &querymoon_nvim::session::Nvim, code: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let value = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                nvim.exec_lua(code, vec![]),
            )
            .await
            .expect("neovim answers")
            .unwrap();
            if value.as_bool() == Some(true) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "never true: {code}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One scenario; splitting it restarts Neovim per step.
    async fn writes_without_where_are_confirmed_in_neovim() {
        use querymoon_db::{config::ConnectionId, secrets::MemorySecrets, store::Store};

        let home = tempfile::tempdir().unwrap();
        let wd = home.path().join("work");
        let connection = wd.join("connections/local");
        std::fs::create_dir_all(connection.join("sql")).unwrap();
        std::fs::write(
            connection.join("connection.toml"),
            "engine = \"sqlite\"\npath = \"x.db\"\n",
        )
        .unwrap();
        let db = rusqlite::Connection::open(connection.join("x.db")).unwrap();
        db.execute_batch("create table t (a integer); insert into t values (0), (0);")
            .unwrap();
        let sum = || -> i64 {
            db.query_row("select sum(a) from t", [], |row| row.get(0))
                .unwrap()
        };
        let reaches = async |expected: i64| {
            for _ in 0..500 {
                if sum() == expected {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            panic!("the sum is {}, not {expected}", sum());
        };
        let file = connection.join("sql/q.sql");
        std::fs::write(&file, "select 1;\nupdate t set a = a + 1;\n").unwrap();

        let connections = Arc::new(crate::connections::Connections::new(
            Store::new(&wd),
            home.path().to_path_buf(),
            Arc::new(MemorySecrets::default()),
            Arc::new(|_| None),
        ));
        let execution =
            crate::execution::Execution::new(connections, Arc::new(|_| {}), 10, None).shared();
        let runtime = crate::runtime_dir::RuntimeDir::create_in(home.path()).unwrap();
        let documents = querymoon_lsp::Documents::new(&wd);
        let context = querymoon_lsp::Context::new(documents, execution.clone());
        let _socket = querymoon_lsp::socket::LspSocket::bind(&runtime.socket(), context).unwrap();
        let editor = Arc::new(Editor::default());
        let mut launch_input = input(&wd, home.path());
        launch_input.plugin = Some(PluginSetup {
            runtime: runtime.runtime(),
            socket: runtime.socket(),
            keymaps: crate::config::Keymaps::default().enabled(),
            icon_fonts: Arc::new(crate::fonts::IconFonts::known(Vec::new())),
        });
        editor.configure(launch_input, Arc::new(|_| {}));
        editor.start().await.unwrap();
        editor.open_file(&file).await.unwrap();
        let nvim = editor.nvim().await.unwrap();
        wait_for_lua(
            &nvim,
            "return #vim.lsp.get_clients({ name = 'querymoon' }) > 0",
        )
        .await;
        let shown = "return require('querymoon.confirm')._open() ~= nil";
        let gone = "return require('querymoon.confirm')._open() == nil";
        let run = "QuerymoonRunFile";

        nvim.command(run).await.unwrap();
        wait_for_lua(&nvim, shown).await;
        let prompt = nvim
            .exec_lua(
                "local p = require('querymoon.confirm')._open() \
                 local c = vim.api.nvim_win_get_config(p.win) \
                 return { c.title[1][1], c.footer[1][1], \
                   table.concat(vim.api.nvim_buf_get_lines(p.buf, 0, -1, false), '\\n'), \
                   vim.api.nvim_get_current_win() == p.win }",
                vec![],
            )
            .await
            .unwrap();
        let prompt = prompt.as_array().unwrap();
        assert_eq!(prompt[0].as_str(), Some(" Run without WHERE on local? "));
        assert_eq!(
            prompt[1].as_str(),
            Some(" <Space> remember  ·  y run  ·  q / <Esc> cancel ")
        );
        assert_eq!(
            prompt[2].as_str(),
            Some(
                "\nWithout WHERE, every row can change:\n\n  line 2  update t set a = a + 1\n\n\
                 [ ] Remember for this session\n"
            )
        );
        assert_eq!(prompt[3].as_bool(), Some(true), "has focus");
        assert_eq!(
            editor.active_buffer().path.as_deref(),
            Some(file.canonicalize().unwrap().as_path()),
            "the app still shows the file and its connection"
        );
        // <CR> does nothing; everything that dismisses the prompt cancels.
        nvim.input("<CR>").await.unwrap();
        for keys in ["<Space>q", "<Esc>", ":q<CR>", "<C-w>c"] {
            wait_for_lua(&nvim, shown).await;
            nvim.input(keys).await.unwrap();
            wait_for_lua(&nvim, gone).await;
            nvim.command(run).await.unwrap();
        }
        // A newer prompt replaces one that is still open.
        wait_for_lua(&nvim, shown).await;
        nvim.exec_lua(
            "first = require('querymoon.confirm')._open().win \
             vim.cmd.wincmd('p') vim.cmd.QuerymoonRunFile()",
            vec![],
        )
        .await
        .unwrap();
        wait_for_lua(
            &nvim,
            "local p = require('querymoon.confirm')._open() \
             return p ~= nil and p.win ~= first and not vim.api.nvim_win_is_valid(first)",
        )
        .await;
        assert_eq!(sum(), 0, "nothing ran so far");

        // Confirmed and remembered: the next run does not ask.
        nvim.input("<Space>").await.unwrap();
        wait_for_lua(
            &nvim,
            "local p = require('querymoon.confirm')._open() return p.remember and \
             vim.api.nvim_get_current_line() == '[x] Remember for this session'",
        )
        .await;
        nvim.input("y").await.unwrap();
        reaches(2).await;
        wait_for_lua(&nvim, gone).await;
        nvim.command(run).await.unwrap();
        reaches(4).await;

        // The session ended: asked again. The prompt closes with its server.
        execution.connection_closed(&ConnectionId::new("local").unwrap());
        nvim.command(run).await.unwrap();
        wait_for_lua(&nvim, shown).await;
        nvim.exec_lua(
            "for _, c in ipairs(vim.lsp.get_clients({ name = 'querymoon' })) do c:stop(true) end",
            vec![],
        )
        .await
        .unwrap();
        wait_for_lua(&nvim, gone).await;
        assert_eq!(sum(), 4);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One scenario; splitting it restarts Neovim per step.
    async fn edit_previews_apply_or_abort_through_the_language_server() {
        let home = tempfile::tempdir().unwrap();
        let wd = home.path().join("work");
        let sql_dir = wd.join("connections/local/sql");
        std::fs::create_dir_all(&sql_dir).unwrap();
        let file = sql_dir.join("edit.sql");
        std::fs::write(&file, "select 1;").unwrap();
        let runtime = crate::runtime_dir::RuntimeDir::create_in(home.path()).unwrap();
        let documents = querymoon_lsp::Documents::new(&wd);
        let _socket =
            querymoon_lsp::socket::LspSocket::bind(&runtime.socket(), test_context(&documents))
                .unwrap();
        let editor = Arc::new(Editor::default());
        let mut launch_input = input(&wd, home.path());
        launch_input.plugin = Some(PluginSetup {
            runtime: runtime.runtime(),
            socket: runtime.socket(),
            keymaps: crate::config::Keymaps::default().enabled(),
            icon_fonts: Arc::new(crate::fonts::IconFonts::known(Vec::new())),
        });
        editor.configure(launch_input, Arc::new(|_| {}));
        editor.start().await.unwrap();
        editor.open_file(&file).await.unwrap();
        let nvim = editor.nvim().await.unwrap();
        wait_for_lua(
            &nvim,
            "return #vim.lsp.get_clients({ name = 'querymoon' }) > 0",
        )
        .await;

        let preview = |id: u64| crate::execution::EditPreview {
            id,
            title: "1 row of t on local".into(),
            statements: vec![
                "update t\nset a = 1\nwhere id = 1;".into(),
                format!("update t\nset b = '{}'\nwhere id = 2;", "x".repeat(300)),
            ],
        };
        let shown = "return require('querymoon')._state().preview ~= nil";
        let messages = |text: &str| {
            format!("return vim.fn.execute('messages'):find('{text}', 1, true) ~= nil")
        };

        // <CR> applies. The user's nowrap stays everywhere else.
        nvim.command("set nowrap").await.unwrap();
        editor.preview_edits(&preview(1)).await.unwrap();
        wait_for_lua(&nvim, shown).await;
        let checks = nvim
            .exec_lua(
                "local p = require('querymoon')._state().preview \
                 local first = vim.fn.win_getid(1) \
                 return { vim.api.nvim_get_current_win() == p.win, vim.bo[p.buf].filetype, \
                   vim.bo[p.buf].modifiable, vim.wo[p.win].wrap, vim.wo[first].wrap, \
                   #vim.lsp.get_clients({ bufnr = p.buf }), \
                   vim.api.nvim_buf_get_lines(p.buf, 0, -1, false)[5], \
                   vim.api.nvim_win_get_config(p.win).footer[1][1] }",
                vec![],
            )
            .await
            .unwrap();
        let checks = checks.as_array().unwrap();
        assert_eq!(checks[0].as_bool(), Some(true), "the preview has focus");
        assert_eq!(checks[1].as_str(), Some("sql"));
        assert_eq!(checks[2].as_bool(), Some(false), "read-only");
        assert_eq!(checks[3].as_bool(), Some(true), "wraps");
        assert_eq!(
            checks[4].as_bool(),
            Some(false),
            "other windows keep nowrap"
        );
        assert_eq!(checks[5].as_u64(), Some(0), "no language server attached");
        assert_eq!(
            checks[6].as_str(),
            Some(""),
            "a blank line between statements"
        );
        assert_eq!(checks[7].as_str(), Some(" <CR> apply  ·  q / <Esc> abort "));
        // Room to read: padded with blank lines and a left margin, at least
        // 60% wide and half as high as the editor.
        let layout = nvim
            .exec_lua(
                "local p = require('querymoon')._state().preview \
                 local lines = vim.api.nvim_buf_get_lines(p.buf, 0, -1, false) \
                 local size = function(...) return { require('querymoon')._preview_size(...) } end \
                 local many = vim.split(string.rep('x', 40, '\\n'), '\\n') \
                 return { lines[1], lines[#lines], vim.wo[p.win].foldcolumn, \
                   vim.api.nvim_win_get_width(p.win) >= math.floor(vim.o.columns * 0.6), \
                   size({ 'short' }, 200, 50), size({ string.rep('x', 150) }, 200, 50), \
                   size({ string.rep('x', 500) }, 100, 30), size(many, 100, 30), \
                   size({ 'a' }, 40, 10) }",
                vec![],
            )
            .await
            .unwrap();
        let layout: Vec<serde_json::Value> = layout
            .as_array()
            .unwrap()
            .iter()
            .map(|v| serde_json::from_str(&v.to_string()).unwrap())
            .collect();
        assert_eq!(layout[0], "", "a blank line above");
        assert_eq!(layout[1], "", "and below");
        assert_eq!(layout[2], "1", "a left margin");
        assert_eq!(layout[3], true);
        assert_eq!(
            layout[4],
            serde_json::json!([120, 25]),
            "60% wide, half high"
        );
        assert_eq!(
            layout[5],
            serde_json::json!([153, 25]),
            "wider for long lines"
        );
        assert_eq!(
            layout[6],
            serde_json::json!([96, 15]),
            "capped width, wrapped"
        );
        assert_eq!(layout[7], serde_json::json!([60, 26]), "capped height");
        assert_eq!(layout[8], serde_json::json!([36, 5]), "small editors");
        nvim.input("<CR>").await.unwrap();
        wait_for_lua(&nvim, &messages("applied 1")).await;
        wait_for_lua(&nvim, "return require('querymoon')._state().preview == nil").await;

        // q aborts; a failed apply is reported. Ids only grow, as in the app.
        editor.preview_edits(&preview(2)).await.unwrap();
        wait_for_lua(&nvim, shown).await;
        nvim.input("q").await.unwrap();
        wait_for_lua(&nvim, &messages("aborted 2")).await;
        editor.preview_edits(&preview(4)).await.unwrap();
        wait_for_lua(&nvim, shown).await;
        nvim.command("QuerymoonApplyEdits").await.unwrap();
        wait_for_lua(&nvim, &messages("conflict 4")).await;

        // Closing the window some other way aborts; a new preview replaces one.
        editor.preview_edits(&preview(5)).await.unwrap();
        wait_for_lua(&nvim, shown).await;
        editor.preview_edits(&preview(6)).await.unwrap();
        let sixth = "local p = require('querymoon')._state().preview return p ~= nil and p.id == 6";
        wait_for_lua(&nvim, sixth).await;
        // An older one arriving late neither shows nor closes the newer one.
        editor.preview_edits(&preview(5)).await.unwrap();
        editor.close_edit_preview(5).await.unwrap();
        wait_for_lua(
            &nvim,
            "vim.schedule(function() vim.g.scheduled = true end) \
             vim.wait(1000, function() return vim.g.scheduled end) return vim.g.scheduled",
        )
        .await;
        wait_for_lua(&nvim, sixth).await;
        nvim.command("close").await.unwrap();
        wait_for_lua(&nvim, &messages("aborted 6")).await;
        let replaced = nvim
            .exec_lua(
                "return vim.fn.execute('messages'):find('aborted 5', 1, true) == nil",
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(
            replaced.as_bool(),
            Some(true),
            "a replaced preview is not answered"
        );
        // Cancel in the panel closes the preview without an answer.
        editor.preview_edits(&preview(7)).await.unwrap();
        wait_for_lua(&nvim, shown).await;
        editor.close_edit_preview(7).await.unwrap();
        wait_for_lua(&nvim, "return require('querymoon')._state().preview == nil").await;
        let answered = nvim
            .exec_lua(
                "return vim.fn.execute('messages'):find('aborted 7', 1, true) ~= nil",
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(answered.as_bool(), Some(false));
        // Cancelled before Neovim got to show it: it stays closed.
        editor.close_edit_preview(8).await.unwrap();
        editor.preview_edits(&preview(8)).await.unwrap();
        // Nothing waiting.
        nvim.command("QuerymoonAbortEdits").await.unwrap();
        wait_for_lua(&nvim, &messages("no changes are waiting")).await;

        let (sent, mut closed) = tokio::sync::mpsc::unbounded_channel();
        editor.on_preview_closed(Arc::new(move |id| sent.send(id).unwrap()));
        let mut expect_closed = async |id| {
            assert_eq!(
                tokio::time::timeout(std::time::Duration::from_secs(5), closed.recv())
                    .await
                    .unwrap(),
                Some(id)
            );
        };

        let answer = async |id, lua: &str| {
            editor.preview_edits(&preview(id)).await.unwrap();
            wait_for_lua(&nvim, shown).await;
            nvim.exec_lua(lua, vec![]).await.unwrap();
        };

        // During restart a stopping client can precede a working one.
        answer(
            9,
            r"
            local clients = vim.lsp.get_clients
            vim.lsp.get_clients = function(filter)
              local result = clients(filter)
              table.insert(result, 1, { is_stopped = function() return true end })
              return result
            end
            require('querymoon').abort_edits()
            vim.lsp.get_clients = clients
            ",
        )
        .await;
        wait_for_lua(&nvim, &messages("aborted 9")).await;

        // A request accepted by the transport can still get an LSP error.
        answer(
            10,
            r"
            local client = vim.lsp.get_clients({ name = 'querymoon' })[1]
            local request = client.request
            client.request = function(_, _, _, reply)
              vim.schedule(function() reply({ code = -32600 }) end)
              return true
            end
            require('querymoon').apply_edits()
            client.request = request
            ",
        )
        .await;
        expect_closed(10).await;

        // No reply at all before exit. Also close another preview during
        // graceful shutdown, while the transport may still accept requests.
        answer(
            11,
            r"
            local client = vim.lsp.get_clients({ name = 'querymoon' })[1]
            client.request = function() return true end
            require('querymoon').apply_edits()
            ",
        )
        .await;
        answer(
            12,
            r"
            vim.lsp.get_clients({ name = 'querymoon' })[1]:stop()
            require('querymoon').abort_edits()
            ",
        )
        .await;
        expect_closed(12).await;
        expect_closed(11).await;
        wait_for_lua(
            &nvim,
            "return #vim.lsp.get_clients({ name = 'querymoon' }) == 0",
        )
        .await;
        for (id, keys) in [(13, "q"), (14, ":close<CR>"), (15, "<CR>")] {
            editor.preview_edits(&preview(id)).await.unwrap();
            wait_for_lua(&nvim, shown).await;
            nvim.input(keys).await.unwrap();
            expect_closed(id).await;
        }
        wait_for_lua(&nvim, &messages("Changes are still in the grid")).await;
        drop(nvim);
        editor.set_session(None).await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One scenario; splitting it restarts Neovim per step.
    async fn shows_sql_and_appends_to_loaded_buffers() {
        let home = tempfile::tempdir().unwrap();
        let wd = home.path().join("work");
        let sql_dir = wd.join("connections/local/sql");
        std::fs::create_dir_all(&sql_dir).unwrap();
        let open = sql_dir.join("open.sql");
        std::fs::write(&open, "select 1;").unwrap();
        let empty = sql_dir.join("empty.sql");
        std::fs::write(&empty, "").unwrap();
        let closed = sql_dir.join("closed.sql");
        std::fs::write(&closed, "select 2;\n").unwrap();
        let runtime = crate::runtime_dir::RuntimeDir::create_in(home.path()).unwrap();
        let documents = querymoon_lsp::Documents::new(&wd);
        let _socket =
            querymoon_lsp::socket::LspSocket::bind(&runtime.socket(), test_context(&documents))
                .unwrap();
        let editor = Arc::new(Editor::default());
        let mut launch_input = input(&wd, home.path());
        launch_input.plugin = Some(PluginSetup {
            runtime: runtime.runtime(),
            socket: runtime.socket(),
            keymaps: Vec::new(),
            icon_fonts: Arc::new(crate::fonts::IconFonts::known(Vec::new())),
        });
        editor.configure(launch_input, Arc::new(|_| {}));
        editor.start().await.unwrap();
        let nvim = editor.nvim().await.unwrap();
        let ddl = [
            "create table t (\n  id int\n);".to_owned(),
            "create index i on t (id);".into(),
        ];

        // Shown read-only with focus, a window at a time; q closes it.
        editor.show_sql("DDL of t", &ddl).await.unwrap();
        wait_for_lua(&nvim, "return require('querymoon')._state().shown ~= nil").await;
        editor.show_sql("DDL of u", &ddl[1..]).await.unwrap();
        wait_for_lua(
            &nvim,
            "local s = require('querymoon')._state().shown \
             return s ~= nil and vim.api.nvim_win_get_config(s.win).title[1][1] == ' DDL of u '",
        )
        .await;
        let checks = nvim
            .exec_lua(
                "local s = require('querymoon')._state().shown \
                 local floats = 0 \
                 for _, w in ipairs(vim.api.nvim_list_wins()) do \
                   if vim.api.nvim_win_get_config(w).relative ~= '' then floats = floats + 1 end \
                 end \
                 return { vim.api.nvim_get_current_win() == s.win, vim.bo[s.buf].modifiable, \
                   vim.bo[s.buf].filetype, floats, \
                   vim.api.nvim_buf_get_lines(s.buf, 0, -1, false)[2] }",
                vec![],
            )
            .await
            .unwrap();
        let checks = checks.as_array().unwrap();
        assert_eq!(checks[0].as_bool(), Some(true), "focused");
        assert_eq!(checks[1].as_bool(), Some(false), "read-only");
        assert_eq!(checks[2].as_str(), Some("sql"));
        assert_eq!(checks[3].as_u64(), Some(1), "the first window was replaced");
        assert_eq!(checks[4].as_str(), Some("create index i on t (id);"));
        nvim.input("q").await.unwrap();
        wait_for_lua(&nvim, "return require('querymoon')._state().shown == nil").await;

        // A loaded buffer gets the DDL (unsaved, one undo step); others do not.
        editor.open_file(&open).await.unwrap();
        wait_for_lua(&nvim, "return vim.fn.expand('%:t') == 'open.sql'").await;
        assert_eq!(editor.append_to_file(&open, &ddl).await, Ok(true));
        assert_eq!(editor.append_to_file(&closed, &ddl).await, Ok(false));
        let lines = nvim
            .exec_lua(
                "local lines = vim.api.nvim_buf_get_lines(0, 0, -1, false) \
                 local modified = vim.bo.modified \
                 vim.cmd('silent undo') \
                 return { lines, modified, vim.api.nvim_buf_get_lines(0, 0, -1, false) }",
                vec![],
            )
            .await
            .unwrap();
        let lines: serde_json::Value = serde_json::from_str(&lines.to_string()).unwrap();
        assert_eq!(
            lines,
            serde_json::json!([
                [
                    "select 1;",
                    "",
                    "create table t (",
                    "  id int",
                    ");",
                    "",
                    "create index i on t (id);"
                ],
                true,
                ["select 1;"]
            ])
        );
        editor.open_file(&empty).await.unwrap();
        wait_for_lua(&nvim, "return vim.fn.expand('%:t') == 'empty.sql'").await;
        assert_eq!(editor.append_to_file(&empty, &ddl[1..]).await, Ok(true));
        let lines = nvim
            .exec_lua("return vim.api.nvim_buf_get_lines(0, 0, -1, false)", vec![])
            .await
            .unwrap();
        assert_eq!(lines.to_string(), r#"["create index i on t (id);"]"#);
        drop(nvim);
        editor.set_session(None).await;
        assert_eq!(editor.append_to_file(&open, &ddl).await, Ok(false));
        assert_eq!(
            editor.show_sql("x", &ddl).await,
            Err(NOT_RUNNING.to_owned())
        );
    }

    #[test]
    fn preview_lines_separate_statements() {
        assert_eq!(
            preview_lines(&["a\nb;".into(), "c;".into()]),
            ["a", "b;", "", "c;"]
        );
        assert_eq!(preview_lines(&[]), Vec::<String>::new());
    }

    #[tokio::test]
    async fn previews_need_a_running_editor() {
        let editor = Editor::default();
        let preview = crate::execution::EditPreview {
            id: 1,
            title: String::new(),
            statements: Vec::new(),
        };
        assert_eq!(
            editor.preview_edits(&preview).await,
            Err(NOT_RUNNING.to_owned())
        );
    }

    #[tokio::test]
    async fn open_file_needs_a_running_editor() {
        let editor = Editor::default();
        assert_eq!(
            editor.open_file(Path::new("/x.sql")).await,
            Err(NOT_RUNNING.to_owned())
        );
    }

    #[tokio::test]
    async fn queued_input_is_applied_in_arrival_order() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let applied: Arc<Mutex<Vec<InputOp>>> = Arc::default();
        let record = Arc::clone(&applied);
        let drain = tokio::spawn(drain_input(rx, move |op| {
            let record = Arc::clone(&record);
            async move {
                // Earlier writes take longer; they must still finish first.
                let delay = match &op {
                    InputOp::Keys(k) if k == "d" => 30,
                    InputOp::Resize { .. } => 10,
                    _ => 0,
                };
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                record.lock().unwrap().push(op.clone());
                match op {
                    InputOp::Keys(k) if k == "fail" => Err("rejected".to_owned()),
                    _ => Ok(()),
                }
            }
        }));
        let ops = vec![
            InputOp::Keys("d".into()),
            InputOp::Resize {
                width: 100,
                height: 30,
            },
            InputOp::Keys("fail".into()),
            InputOp::Mouse(mouse("left", "press", "")),
            InputOp::Keys("w".into()),
        ];
        for op in &ops {
            tx.send(op.clone()).unwrap();
        }
        drop(tx);
        drain.await.unwrap();
        assert_eq!(
            *applied.lock().unwrap(),
            ops,
            "a failure does not stop the queue"
        );
    }

    #[tokio::test]
    async fn rapid_keys_reach_neovim_in_order_and_the_queue_follows_the_session() {
        let home = tempfile::tempdir().unwrap();
        let (editor, _) = configured(home.path());
        editor.start().await.unwrap();
        editor.input("i").unwrap();
        for key in "the quick brown fox".split_inclusive(' ') {
            editor.input(key).unwrap();
            editor.resize(90, 20).unwrap();
        }
        editor.input("<Esc>").unwrap();
        let nvim = editor.nvim().await.unwrap();
        let line = wait_for("the typed line", async || {
            let line = nvim.get_current_line().await.unwrap();
            (line.len() == 19).then_some(line)
        })
        .await;
        assert_eq!(line, "the quick brown fox");

        // A restart gets a new queue; without a session nothing is queued.
        editor.start().await.unwrap();
        editor.input("ix<Esc>").unwrap();
        let nvim = editor.nvim().await.unwrap();
        wait_for("input to the new session", async || {
            (nvim.get_current_line().await.unwrap() == "x").then_some(())
        })
        .await;
        editor.set_session(None).await;
        assert_eq!(editor.input("i"), Err(NOT_RUNNING.to_owned()));
    }

    /// What Neovim shows instead of the expected swap file prompt.
    async fn describe_missing_prompt(
        nvim: &querymoon_nvim::session::Nvim,
        mode: &[(querymoon_nvim::Value, querymoon_nvim::Value)],
        swap_file: &Path,
    ) -> String {
        let state = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            nvim.exec_lua(
                "return vim.inspect({ name = vim.api.nvim_buf_get_name(0), \
                 swap = vim.fn.swapname('%'), directory = vim.o.directory, \
                 messages = vim.fn.execute('messages'), \
                 autocmds = vim.fn.execute('autocmd SwapExists') })",
                vec![],
            ),
        )
        .await;
        format!(
            "no swap file prompt; mode {mode:?}, expected swap {}, swap dir {:?}, state {state:?}",
            swap_file.display(),
            std::fs::read_dir(swap_file.parent().unwrap())
                .map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>()),
        )
    }

    /// Regression for opening a file whose swap file makes Neovim prompt (E325):
    /// the open returns, the session stays usable and the prompt is answered with
    /// keys typed in the editor.
    #[tokio::test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "swap-file prompt test fails on macOS CI, see #66"
    )]
    async fn opening_a_file_with_a_swap_file_prompts_in_the_editor() {
        let home = tempfile::tempdir().unwrap();
        // Swap file names encode the file's full path; on macOS the temp dir is
        // behind a symlink (/var -> /private/var), so use one spelling throughout.
        let root = home.path().canonicalize().unwrap();
        let wd = root.join("work");
        std::fs::create_dir_all(&wd).unwrap();
        let file = wd.join("a.sql");
        std::fs::write(&file, "select 1;").unwrap();
        let launch_input = input(&wd, root.as_path());

        // A crashed Neovim leaves a swap file with unsaved changes behind. It
        // writes a marker (naming the swap file) only once `:preserve` has written
        // the change: an unmodified swap file would be deleted without a prompt.
        let marker = root.join("preserved");
        let mut crashed = std::process::Command::new("nvim")
            .args(["--headless", "-c", "normal! ix", "-c", "preserve", "-c"])
            .arg(format!(
                "call writefile([swapname('%')], '{}')",
                marker.display()
            ))
            .arg(&file)
            .envs(launch_input.env.iter().map(|(k, v)| (k, v)))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let swap_file = wait_for("the preserved swap file", async || {
            std::fs::read_to_string(&marker)
                .ok()
                .map(|s| PathBuf::from(s.trim()))
                .filter(|p| p.is_file())
        })
        .await;
        crashed.kill().unwrap();
        crashed.wait().unwrap();
        assert!(swap_file.is_file(), "{}", swap_file.display());

        let runtime = crate::runtime_dir::RuntimeDir::create_in(home.path()).unwrap();
        let documents = querymoon_lsp::Documents::new(&wd);
        let _socket =
            querymoon_lsp::socket::LspSocket::bind(&runtime.socket(), test_context(&documents))
                .unwrap();
        let mut launch_input = launch_input;
        launch_input.plugin = Some(PluginSetup {
            runtime: runtime.runtime(),
            socket: runtime.socket(),
            keymaps: Vec::new(),
            icon_fonts: Arc::new(crate::fonts::IconFonts::known(Vec::new())),
        });
        let editor = Arc::new(Editor::default());
        editor.configure(launch_input, Arc::new(|_| {}));
        editor.start().await.unwrap();

        let quick = std::time::Duration::from_secs(5);
        tokio::time::timeout(quick, editor.open_file(&file))
            .await
            .expect("open_file returns while Neovim prompts")
            .unwrap();
        let nvim = editor.nvim().await.unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let mode = nvim.get_mode().await.unwrap();
            let prompting = mode
                .iter()
                .any(|(k, v)| k.as_str() == Some("mode") && v.as_str() == Some("r?"));
            if prompting {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                describe_missing_prompt(&nvim, &mode, &swap_file).await
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // The session lock is free and queued writes still go through.
        assert!(
            tokio::time::timeout(quick, editor.has_session())
                .await
                .unwrap()
        );
        editor.resize(100, 30).unwrap();
        editor.input("e").unwrap(); // (E)dit anyway
        let opened = wait_for("the file to open", async || {
            let state = nvim
                .exec_lua(
                    "return vim.api.nvim_buf_get_name(0) .. ':' .. tostring(vim.bo.readonly)",
                    vec![],
                )
                .await
                .unwrap();
            state
                .as_str()
                .filter(|s| s.contains("a.sql"))
                .map(str::to_owned)
        })
        .await;
        assert!(opened.ends_with(":false"), "{opened}");
        editor.set_session(None).await;
    }
}

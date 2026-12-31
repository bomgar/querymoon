//! Tauri commands callable from the frontend. Keep these as thin wrappers around
//! tested functions.

use crate::config::EditorConfig;
use crate::connections::{
    ConnectionDetails, ConnectionSummary, Connections, NodeRef, PasswordAnswer, PasswordChange,
    TreeNode,
};
use crate::editor::{ActiveBuffer, Editor, EditorStatus, MouseInput};
use crate::execution::{Execution, SessionState, TransactionEnd};
use crate::fonts::IconFonts;
use crate::passwords::PasswordRequest;
use crate::search::CatalogOutline;
use crate::settings::{LoadedSettings, SaveOutcome, SettingChange, SettingsFile};
use crate::tokens::PasswordCommand;
use crate::workspace::WorkspaceInfo;
use querymoon_db::config::{ConnectionConfig, ConnectionId};
use querymoon_db::driver::{DdlObject, Page};
use querymoon_nvim::grid::Frame;
use serde::Deserialize;
use std::sync::Arc;
use tauri::ipc::Channel;

/// Log level of a message forwarded from the frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum FrontendLogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

/// Writes a frontend message to the backend log under the `frontend` target.
pub fn log_frontend_message(level: FrontendLogLevel, message: &str) {
    match level {
        FrontendLogLevel::Error => tracing::error!(target: "frontend", "{message}"),
        FrontendLogLevel::Warn => tracing::warn!(target: "frontend", "{message}"),
        FrontendLogLevel::Info => tracing::info!(target: "frontend", "{message}"),
        FrontendLogLevel::Debug => tracing::debug!(target: "frontend", "{message}"),
    }
}

#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn log_counts(log: tauri::State<'_, crate::logging::AppLog>) -> crate::logging::LogCounts {
    log.counts()
}

/// # Errors
/// If the editor or log is unavailable.
#[tauri::command]
pub async fn log_open(editor: tauri::State<'_, Arc<Editor>>) -> Result<(), String> {
    editor.open_log().await
}

/// Returns the workspace resolved at startup.
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn workspace_info(state: tauri::State<'_, WorkspaceInfo>) -> WorkspaceInfo {
    state.inner().clone()
}

/// Returns the current status of the embedded Neovim. Changes are also pushed as
/// [`crate::editor::STATUS_EVENT`] events.
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn editor_status(editor: tauri::State<'_, Arc<Editor>>) -> EditorStatus {
    editor.status()
}

/// The `[editor]` settings from the config file.
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn editor_settings(config: tauri::State<'_, EditorConfig>) -> EditorConfig {
    config.inner().clone()
}

/// Attaches the frontend's grid renderer: it receives a snapshot, then every frame.
///
/// # Errors
///
/// If the snapshot cannot be delivered.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State and Channel by value.
pub fn editor_attach(
    editor: tauri::State<'_, Arc<Editor>>,
    on_frame: Channel<Frame>,
) -> Result<(), String> {
    editor.attach(Box::new(move |frame: &Frame| {
        on_frame.send(frame.clone()).map_err(|e| e.to_string())
    }))
}

/// Sends keys in Neovim notation (e.g. `<C-w>`) to the embedded Neovim.
///
/// Input, resize and mouse commands are synchronous: Tauri runs them one after
/// another as they arrive, so they enter the editor's input queue in order.
///
/// # Errors
///
/// If Neovim is not running.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State and arguments by value.
pub fn editor_input(editor: tauri::State<'_, Arc<Editor>>, keys: String) -> Result<(), String> {
    editor.input(&keys)
}

/// Asks Neovim to resize its grid to the given size in cells.
///
/// # Errors
///
/// If the size is invalid or Neovim is not running.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn editor_resize(
    editor: tauri::State<'_, Arc<Editor>>,
    width: u16,
    height: u16,
) -> Result<(), String> {
    editor.resize(width, height)
}

/// Sends a mouse event (cell coordinates) to Neovim.
///
/// # Errors
///
/// If the event is invalid or Neovim is not running.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State and arguments by value.
pub fn editor_mouse(
    editor: tauri::State<'_, Arc<Editor>>,
    event: MouseInput,
) -> Result<(), String> {
    editor.mouse(&event)
}

/// Pastes the clipboard (or the primary selection) into Neovim, like a
/// terminal's bracketed paste, in order with typed keys. Nothing happens when
/// there is no text.
///
/// # Errors
///
/// If Neovim is not running.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn editor_paste(
    editor: tauri::State<'_, Arc<Editor>>,
    source: crate::clipboard::PasteSource,
) -> Result<(), String> {
    editor.paste(crate::editor::Pasted::From(source))
}

/// Restarts the embedded Neovim (e.g. after it exited or failed to start).
///
/// # Errors
///
/// If a start is already in progress.
#[tauri::command]
pub async fn editor_restart(editor: tauri::State<'_, Arc<Editor>>) -> Result<(), String> {
    let editor = Arc::clone(&editor);
    editor.restart().await
}

/// Installed fonts with Nerd Font icons, to append to the editor's font list.
///
/// # Errors
///
/// Never; async commands with `State` must return a `Result`.
#[tauri::command]
pub async fn editor_font_fallbacks(
    fonts: tauri::State<'_, Arc<IconFonts>>,
) -> Result<Vec<String>, String> {
    Ok(fonts
        .get_or_detect(crate::fonts::detect_icon_fallbacks)
        .await)
}

/// All connections of the working directory with their status.
///
/// # Errors
///
/// The connections directory cannot be read.
#[tauri::command]
pub async fn connections_list(
    connections: tauri::State<'_, Arc<Connections>>,
) -> Result<Vec<ConnectionSummary>, String> {
    connections.list().await
}

/// Children of a tree node (connects lazily when needed).
///
/// # Errors
///
/// Invalid node, unreadable files or failed queries.
#[tauri::command]
pub async fn connection_children(
    connections: tauri::State<'_, Arc<Connections>>,
    node: NodeRef,
) -> Result<Vec<TreeNode>, String> {
    connections.children(&node).await
}

/// Children of a connection after files changed (never asks for a password
/// or runs a password command).
///
/// # Errors
///
/// As [`connection_children`].
#[tauri::command]
pub async fn connection_reload_children(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
) -> Result<Vec<TreeNode>, String> {
    connections.reload_children(&id).await
}

/// Opens a connection's metadata session.
///
/// # Errors
///
/// Why connecting failed.
#[tauri::command]
pub async fn connection_connect(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
) -> Result<(), String> {
    connections.session(&id).await.map(drop)
}

/// Closes a connection's metadata session.
///
/// # Errors
///
/// Invalid id.
#[tauri::command]
pub async fn connection_disconnect(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
) -> Result<(), String> {
    connections.disconnect(&id).await
}

/// Asks for a SQLite database file. `None` if the dialog was cancelled.
///
/// # Errors
///
/// The dialog returned something that is not a local path.
#[tauri::command]
pub async fn pick_sqlite_file(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Arc<Connections>>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (chosen, picked) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("SQLite database file")
        .pick_file(move |path| {
            let _ = chosen.send(path);
        });
    let Some(path) = picked.await.ok().flatten() else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|e| e.to_string())?;
    Ok(Some(connections.picked_sqlite_path(&path)))
}

/// A connection's config for the edit dialog.
///
/// # Errors
///
/// Missing or invalid connection.
#[tauri::command]
pub async fn connection_details(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
) -> Result<ConnectionDetails, String> {
    connections.details(&id).await
}

/// Creates or updates a connection.
///
/// # Errors
///
/// Invalid id, existing/missing connection, file or keychain errors.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri deserializes into owned values.
pub async fn connection_save(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
    create: bool,
    config: ConnectionConfig,
    password: PasswordChange,
) -> Result<(), String> {
    connections.save(&id, create, &config, password).await
}

/// Deletes a connection (its SQL files are kept).
///
/// # Errors
///
/// Missing connection or file errors.
#[tauri::command]
pub async fn connection_delete(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
) -> Result<(), String> {
    connections.delete(&id).await
}

/// Tests a (possibly unsaved) connection config; returns the server version.
///
/// # Errors
///
/// Why connecting failed.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri deserializes into owned values.
pub async fn connection_test(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
    config: ConnectionConfig,
    password: Option<String>,
) -> Result<String, String> {
    connections.test(&id, &config, password).await
}

/// Password requests not answered yet (also pushed as
/// [`crate::passwords::PASSWORD_REQUEST_EVENT`] events).
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn password_requests(connections: tauri::State<'_, Arc<Connections>>) -> Vec<PasswordRequest> {
    connections.password_requests()
}

/// Answers a password request; `None` cancels it.
///
/// # Errors
///
/// The password could not be saved in the keychain.
#[tauri::command]
pub async fn password_answer(
    connections: tauri::State<'_, Arc<Connections>>,
    request_id: u64,
    answer: Option<PasswordAnswer>,
) -> Result<(), String> {
    connections.answer_password(request_id, answer).await
}

/// Password commands that are running (also pushed as
/// [`crate::tokens::PASSWORD_COMMAND_EVENT`] events).
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn password_commands(connections: tauri::State<'_, Arc<Connections>>) -> Vec<PasswordCommand> {
    connections.password_commands()
}

/// Approves a pending password command.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn password_command_approve(connections: tauri::State<'_, Arc<Connections>>, run_id: u64) {
    connections.approve_password_command(run_id);
}

/// Ends a password command; the actions waiting for it fail.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn password_command_cancel(connections: tauri::State<'_, Arc<Connections>>, run_id: u64) {
    connections.cancel_password_command(run_id);
}

/// The buffer currently shown in Neovim (changes are pushed as
/// [`crate::editor::ACTIVE_BUFFER_EVENT`] events).
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn editor_active_buffer(editor: tauri::State<'_, Arc<Editor>>) -> ActiveBuffer {
    editor.active_buffer()
}

/// Opens a file of the working directory in Neovim.
///
/// # Errors
///
/// The path is not a file inside the working directory, or Neovim cannot open it.
#[tauri::command]
pub async fn editor_open_file(
    editor: tauri::State<'_, Arc<Editor>>,
    workspace: tauri::State<'_, WorkspaceInfo>,
    path: String,
) -> Result<(), String> {
    let path =
        crate::files::validate_open_path(std::path::Path::new(&path), &workspace.working_dir_path)?;
    editor.open_file(&path).await
}

/// Creates an empty SQL file for a connection; returns its path.
///
/// # Errors
///
/// Invalid name, missing connection or an existing file.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn connection_new_sql_file(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
    name: String,
) -> Result<String, String> {
    connections
        .new_sql_file(&id, &name)
        .map(|p| p.display().to_string())
}

/// Renames a SQL file of a connection; its buffer follows. Returns the new path.
///
/// # Errors
///
/// Missing connection or file, invalid or taken name, or I/O errors.
#[tauri::command]
pub async fn sql_file_rename(
    connections: tauri::State<'_, Arc<Connections>>,
    editor: tauri::State<'_, Arc<Editor>>,
    id: String,
    name: String,
    new_name: String,
) -> Result<String, String> {
    let dir = connections.sql_dir(&id)?;
    let (old, new) = crate::sql_files::rename(&dir, &name, &new_name)?;
    if old == new {
        return Ok(new.display().to_string());
    }
    if let Err(err) = editor.file_renamed(&old, &new).await {
        tracing::warn!(sensitive = %err, "the editor could not follow the rename of {name}");
    }
    Ok(new.display().to_string())
}

/// Copies a SQL file of a connection to a new file; returns its path.
///
/// # Errors
///
/// Missing connection or file, invalid or taken name, or I/O errors.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn sql_file_duplicate(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
    name: String,
    new_name: String,
) -> Result<String, String> {
    let dir = connections.sql_dir(&id)?;
    crate::sql_files::duplicate(&dir, &name, &new_name).map(|p| p.display().to_string())
}

/// Runs a blocking clipboard call on a blocking thread: the clipboard's owner
/// is asked (on Wayland without a timeout), which must not hold up a runtime
/// worker.
async fn clipboard_call<T: Send + 'static>(
    clipboard: &Arc<crate::clipboard::FileClipboard>,
    f: impl FnOnce(&crate::clipboard::FileClipboard) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let clipboard = Arc::clone(clipboard);
    tauri::async_runtime::spawn_blocking(move || f(&clipboard))
        .await
        .map_err(|e| e.to_string())?
}

/// Puts a SQL file of a connection on the system clipboard as a file; `cut`:
/// pasting it moves it.
///
/// # Errors
///
/// Missing connection or file, or the clipboard cannot be written.
#[tauri::command]
pub async fn sql_file_copy(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Arc<Connections>>,
    clipboard: tauri::State<'_, Arc<crate::clipboard::FileClipboard>>,
    id: String,
    name: String,
    cut: bool,
) -> Result<(), String> {
    let path = crate::sql_files::existing(&connections.sql_dir(&id)?, &name)?;
    clipboard_call(&clipboard, move |c| c.put(&app, &path, cut)).await
}

/// What pasting the clipboard's files into a connection does.
///
/// # Errors
///
/// Missing connection, or the clipboard cannot be read.
#[tauri::command]
pub async fn sql_files_paste_plan(
    connections: tauri::State<'_, Arc<Connections>>,
    clipboard: tauri::State<'_, Arc<crate::clipboard::FileClipboard>>,
    id: String,
) -> Result<crate::sql_files::PastePlan, String> {
    let dir = connections.sql_dir(&id)?;
    clipboard_call(&clipboard, move |c| {
        let held = c.files()?;
        Ok(crate::sql_files::paste_plan(
            &held.files,
            held.cut.as_deref(),
            &dir,
        ))
    })
    .await
}

/// Pastes a file (from [`sql_files_paste_plan`]) into a connection as `new_name`.
/// It is moved (its buffer follows) if it is the file cut in the tree and the
/// clipboard still holds it, else copied. Returns the new path.
///
/// # Errors
///
/// Missing connection, not a SQL file, invalid or taken name, the clipboard
/// cannot be read, or I/O errors.
#[tauri::command]
pub async fn sql_file_paste(
    connections: tauri::State<'_, Arc<Connections>>,
    editor: tauri::State<'_, Arc<Editor>>,
    clipboard: tauri::State<'_, Arc<crate::clipboard::FileClipboard>>,
    id: String,
    source: String,
    new_name: String,
) -> Result<String, String> {
    let dir = connections.sql_dir(&id)?;
    let source = std::path::PathBuf::from(source);
    let (cut, (old, new)) = clipboard_call(&clipboard, move |c| {
        let cut = c.files()?.cut.as_ref() == Some(&source);
        let paths = crate::sql_files::paste(&source, &dir, &new_name, cut)?;
        if cut {
            c.moved(&source);
        }
        Ok((cut, paths))
    })
    .await?;
    if cut && let Err(err) = editor.file_renamed(&old, &new).await {
        tracing::warn!(
            sensitive = %err, "the editor could not follow the move of {}",
            old.display()
        );
    }
    Ok(new.display().to_string())
}

/// Copies the name of a database object to the clipboard, quoted as the
/// connection's dialect needs it.
///
/// # Errors
///
/// Missing connection, or the clipboard is not available.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes arguments by value.
pub fn tree_copy_name(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
    name: String,
) -> Result<(), String> {
    use crate::execution::Sessions;
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let dialect = connections.dialect(&ConnectionId::new(&id)?)?;
    let text = querymoon_lsp::intelligence::quote_if_needed(&name, dialect);
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

/// Whether a SQL file of a connection is open with unsaved changes.
///
/// # Errors
///
/// Missing connection or file, or the editor's RPC error.
#[tauri::command]
pub async fn sql_file_modified(
    connections: tauri::State<'_, Arc<Connections>>,
    editor: tauri::State<'_, Arc<Editor>>,
    id: String,
    name: String,
) -> Result<bool, String> {
    let path = crate::sql_files::existing(&connections.sql_dir(&id)?, &name)?;
    editor.file_modified(&path).await
}

/// Deletes a SQL file of a connection permanently; its buffer is wiped.
///
/// # Errors
///
/// Missing connection or file, or I/O errors.
#[tauri::command]
pub async fn sql_file_delete(
    connections: tauri::State<'_, Arc<Connections>>,
    editor: tauri::State<'_, Arc<Editor>>,
    id: String,
    name: String,
) -> Result<(), String> {
    let path = crate::sql_files::delete(&connections.sql_dir(&id)?, &name)?;
    if let Err(err) = editor.file_deleted(&path).await {
        tracing::warn!(sensitive = %err, "the editor could not close the deleted {name}");
    }
    Ok(())
}

/// Shows the DDL of a tree object in a floating window in Neovim.
///
/// # Errors
///
/// The object has no DDL (or is gone), or Neovim is not running.
#[tauri::command]
pub async fn ddl_show(
    connections: tauri::State<'_, Arc<Connections>>,
    editor: tauri::State<'_, Arc<Editor>>,
    id: String,
    object: DdlObject,
) -> Result<(), String> {
    let statements = crate::ddl::statements(&connections, &id, &object).await?;
    editor
        .show_sql(&crate::ddl::title(&object), &statements)
        .await
}

/// Copies the DDL of a tree object to the clipboard.
///
/// # Errors
///
/// The object has no DDL (or is gone), or the clipboard is not available.
#[tauri::command]
pub async fn ddl_copy(
    app: tauri::AppHandle,
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
    object: DdlObject,
) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let statements = crate::ddl::statements(&connections, &id, &object).await?;
    app.clipboard()
        .write_text(querymoon_db::driver::ddl_text(&statements))
        .map_err(|e| e.to_string())
}

/// Writes the DDL of a tree object to a new SQL file of its connection;
/// returns the file's path.
///
/// # Errors
///
/// The object has no DDL (or is gone), invalid or taken name, I/O errors.
#[tauri::command]
pub async fn ddl_new_file(
    connections: tauri::State<'_, Arc<Connections>>,
    id: String,
    object: DdlObject,
    name: String,
) -> Result<String, String> {
    let statements = crate::ddl::statements(&connections, &id, &object).await?;
    crate::ddl::new_file(&connections, &id, &name, &statements).map(|p| p.display().to_string())
}

/// Appends the DDL of a tree object to a SQL file of its connection (to its
/// buffer when Neovim has it loaded); returns the file's path.
///
/// # Errors
///
/// The object has no DDL (or is gone), missing file, the buffer cannot be
/// changed, I/O errors.
#[tauri::command]
pub async fn ddl_append(
    connections: tauri::State<'_, Arc<Connections>>,
    editor: tauri::State<'_, Arc<Editor>>,
    id: String,
    object: DdlObject,
    name: String,
) -> Result<String, String> {
    let statements = crate::ddl::statements(&connections, &id, &object).await?;
    crate::ddl::append(&connections, &editor, &id, &name, &statements)
        .await
        .map(|p| p.display().to_string())
}

/// Forwards a frontend log message (e.g. an uncaught error) to the backend log.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri deserializes into owned values.
pub fn log_frontend(level: FrontendLogLevel, message: String) {
    log_frontend_message(level, &message);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn captured(f: impl FnOnce()) -> String {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        let bytes = buffer.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn forwards_each_level_under_frontend_target() {
        let out = captured(|| {
            log_frontend_message(FrontendLogLevel::Error, "e-msg");
            log_frontend_message(FrontendLogLevel::Warn, "w-msg");
            log_frontend_message(FrontendLogLevel::Info, "i-msg");
            log_frontend(FrontendLogLevel::Debug, "d-msg".into());
        });
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 4, "{out}");
        for (line, (level, msg)) in lines.iter().zip([
            ("ERROR", "e-msg"),
            ("WARN", "w-msg"),
            ("INFO", "i-msg"),
            ("DEBUG", "d-msg"),
        ]) {
            assert!(line.contains(level), "{line}");
            assert!(line.contains("frontend"), "{line}");
            assert!(line.ends_with(msg), "{line}");
        }
    }

    #[test]
    fn levels_deserialize_from_lowercase() {
        let level: FrontendLogLevel = serde_json::from_str("\"warn\"").unwrap();
        assert_eq!(level, FrontendLogLevel::Warn);
        assert!(serde_json::from_str::<FrontendLogLevel>("\"fatal\"").is_err());
    }
}

/// Fetches the next page of an open result.
///
/// # Errors
///
/// Invalid id, the result is closed, or reading failed.
#[tauri::command]
pub async fn result_fetch(
    execution: tauri::State<'_, Arc<Execution>>,
    connection_id: String,
    result_id: u64,
) -> Result<Page, String> {
    let id = ConnectionId::new(&connection_id)?;
    execution.fetch(&id, result_id).await
}

/// Cancels the query running on a connection (no-op if none runs).
///
/// # Errors
///
/// Invalid id.
#[tauri::command]
pub async fn query_cancel(
    execution: tauri::State<'_, Arc<Execution>>,
    connection_id: String,
) -> Result<(), String> {
    let id = ConnectionId::new(&connection_id)?;
    execution.cancel_connection(&id).await;
    Ok(())
}

/// The session state of a connection (auto-commit, transaction) for the
/// connection header; does not connect.
///
/// # Errors
///
/// Invalid id.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn session_state(
    execution: tauri::State<'_, Arc<Execution>>,
    connection_id: String,
) -> Result<SessionState, String> {
    let id = ConnectionId::new(&connection_id)?;
    Ok(execution.session_state(&id))
}

/// Switches auto-commit of a connection's session.
///
/// # Errors
///
/// Invalid id.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn session_set_auto_commit(
    execution: tauri::State<'_, Arc<Execution>>,
    connection_id: String,
    enabled: bool,
) -> Result<SessionState, String> {
    let id = ConnectionId::new(&connection_id)?;
    Ok(execution.set_auto_commit(&id, enabled))
}

/// Commits or rolls back the transaction of a connection's session.
///
/// # Errors
///
/// Invalid id, a running query, a failed transaction (commit), or the
/// database refused.
#[tauri::command]
pub async fn transaction_end(
    execution: tauri::State<'_, Arc<Execution>>,
    connection_id: String,
    end: TransactionEnd,
) -> Result<SessionState, String> {
    let id = ConnectionId::new(&connection_id)?;
    execution.end_transaction(&id, end).await
}

/// Quits the app (after the frontend dealt with open transactions); goes
/// through the usual close flow, so Neovim saves first.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes the handle by value.
pub fn app_quit(app: tauri::AppHandle) {
    app.exit(0);
}

/// Forgets a connection's schema catalog so completion and hover reload it.
///
/// # Errors
///
/// Invalid id.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn catalog_refresh(
    execution: tauri::State<'_, Arc<Execution>>,
    connection_id: String,
) -> Result<(), String> {
    let id = ConnectionId::new(&connection_id)?;
    execution.refresh_catalog(&id);
    Ok(())
}

/// The schemas, tables and views the tree's search looks through; `None` when
/// the connection is not connected (searching never connects).
///
/// # Errors
///
/// Invalid id, or loading the catalog failed.
#[tauri::command]
pub async fn catalog_outline(
    connections: tauri::State<'_, Arc<Connections>>,
    execution: tauri::State<'_, Arc<Execution>>,
    connection_id: String,
) -> Result<Option<CatalogOutline>, String> {
    let id = ConnectionId::new(&connection_id)?;
    if !connections.is_connected(&id).await {
        return Ok(None);
    }
    execution.catalog_outline(&id).await.map(Some)
}

/// The current app theme (tokens from the colorscheme plus overrides).
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn theme_current(
    theme: tauri::State<'_, Arc<crate::theme::ThemeState>>,
) -> crate::theme::Theme {
    theme.current()
}

/// Re-runs statement `index` of run `run_id` sorted by a column (`column: None`
/// runs it unsorted). The statement is the one the backend ran; the frontend only
/// refers to it.
///
/// # Errors
///
/// The run is gone, the statement changes data, busy or unreachable connection,
/// or the statement failed.
#[tauri::command]
pub async fn result_sort(
    execution: tauri::State<'_, Arc<Execution>>,
    run_id: u64,
    index: usize,
    column: Option<usize>,
    descending: bool,
) -> Result<crate::execution::SingleResult, String> {
    let sort = column.map(|column| crate::execution::Sort { column, descending });
    execution.sort(run_id, index, sort).await
}

/// Whether a statement's result can be edited, and which of its columns.
///
/// # Errors
///
/// The run is gone, or the database could not be asked.
#[tauri::command]
pub async fn result_editability(
    execution: tauri::State<'_, Arc<Execution>>,
    run_id: u64,
    index: usize,
) -> Result<crate::editing::Editability, String> {
    execution.editability(run_id, index).await
}

/// Prepares the statements that save edited cells of a result and returns the
/// id of their review, which every later step and `Edits*` event refers to.
/// Nothing is shown yet ([`result_show_edits`]), so the panel knows the id
/// before anything can happen to the review.
///
/// # Errors
///
/// The result cannot be edited, an edit does not fit it, or nothing changed.
#[tauri::command]
pub async fn result_prepare_edits(
    execution: tauri::State<'_, Arc<Execution>>,
    run_id: u64,
    index: usize,
    edits: Vec<crate::editing::RowEdit>,
) -> Result<u64, String> {
    execution.prepare_edits(run_id, index, &edits).await
}

/// Shows prepared edits in Neovim, to be applied or aborted there (the outcome
/// arrives as a query event).
///
/// # Errors
///
/// They are not waiting any more, or Neovim cannot show them; either way the
/// review is over.
#[tauri::command]
pub async fn result_show_edits(
    execution: tauri::State<'_, Arc<Execution>>,
    editor: tauri::State<'_, Arc<Editor>>,
    id: u64,
) -> Result<(), String> {
    let preview = execution.edit_preview(id)?;
    if let Err(err) = editor.preview_edits(&preview).await {
        execution.drop_edits(id);
        return Err(format!("Cannot show the changes in the editor: {err}"));
    }
    Ok(())
}

/// Aborts a review from the panel (Cancel) and closes its preview; nothing if
/// it is not waiting any more.
///
/// # Errors
///
/// None: closing a preview that is gone already is no failure (Tauri commands
/// return a `Result`).
#[tauri::command]
pub async fn result_abort_edits(
    execution: tauri::State<'_, Arc<Execution>>,
    editor: tauri::State<'_, Arc<Editor>>,
    id: u64,
) -> Result<(), String> {
    if execution.abort_edits(id).is_ok()
        && let Err(err) = editor.close_edit_preview(id).await
    {
        tracing::debug!(sensitive = %err, "closing the edit preview");
    }
    Ok(())
}

/// The copy/export settings (config defaults + remembered choices).
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn result_settings(
    settings: tauri::State<'_, Arc<crate::result_settings::ResultSettingsStore>>,
) -> crate::result_settings::ResultSettings {
    settings.current()
}

/// Remembers a changed copy format and/or header choice.
///
/// # Errors
///
/// The state file cannot be written.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn result_settings_set(
    settings: tauri::State<'_, Arc<crate::result_settings::ResultSettingsStore>>,
    copy_format: Option<querymoon_db::export::Format>,
    header: Option<bool>,
) -> Result<crate::result_settings::ResultSettings, String> {
    settings.update(copy_format, header)
}

/// The settings dialog's content, read from `config.toml` now.
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn settings_load(file: tauri::State<'_, SettingsFile>) -> LoadedSettings {
    file.load()
}

/// Writes changed settings to `config.toml` if it still has the `loaded` text.
///
/// # Errors
///
/// The file cannot be read or written.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State and arguments by value.
pub fn settings_save(
    file: tauri::State<'_, SettingsFile>,
    loaded: Option<String>,
    changes: Vec<SettingChange>,
) -> Result<SaveOutcome, String> {
    file.save(loaded.as_deref(), &changes)
}

/// Opens `config.toml` in Neovim.
///
/// # Errors
///
/// Neovim cannot open it; the message has the path.
#[tauri::command]
pub async fn settings_open_file(
    editor: tauri::State<'_, Arc<Editor>>,
    file: tauri::State<'_, SettingsFile>,
) -> Result<(), String> {
    editor
        .open_file(file.path())
        .await
        .map_err(|err| format!("{err}. File: {}", file.display()))
}

/// The connection tree's remembered expanded and selected nodes.
#[tauri::command]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn tree_state(
    store: tauri::State<'_, crate::tree_state::TreeStateStore>,
) -> crate::tree_state::TreeState {
    store.load()
}

/// Remembers the connection tree's expanded and selected nodes.
///
/// # Errors
///
/// The state file cannot be written.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes State by value.
pub fn tree_state_save(
    store: tauri::State<'_, crate::tree_state::TreeStateStore>,
    state: crate::tree_state::TreeState,
) -> Result<(), String> {
    store.save(&state)
}

/// Copies rows (or columns) to the clipboard in a format.
///
/// # Errors
///
/// The clipboard is not available.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes arguments by value.
pub fn copy_rows(
    app: tauri::AppHandle,
    format: querymoon_db::export::Format,
    header: bool,
    columns: Vec<querymoon_db::driver::ResultColumn>,
    rows: Vec<Vec<querymoon_db::driver::Cell>>,
) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let text = querymoon_db::export::format_rows(format, &columns, &rows, header);
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

/// Copies plain text (a single cell's value) to the clipboard.
///
/// # Errors
///
/// The clipboard is not available.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri passes arguments by value.
pub fn copy_text(app: tauri::AppHandle, text: String) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

/// Asks where to save, then exports the result of statement `index` of run
/// `run_id` there (re-run with its current sort, streamed). `None` if the save
/// dialog was cancelled.
///
/// # Errors
///
/// The run is gone, the statement changes data, or the export failed or was
/// cancelled.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // One flat command for the frontend.
pub async fn result_export(
    app: tauri::AppHandle,
    execution: tauri::State<'_, Arc<Execution>>,
    exports: tauri::State<'_, Arc<crate::export::Exports>>,
    run_id: u64,
    index: usize,
    format: querymoon_db::export::Format,
    header: bool,
    name: String,
    export_id: u64,
    on_progress: Channel<u64>,
) -> Result<Option<crate::export::ExportSummary>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (connection, sql) = execution.export_source(run_id, index)?;
    let (chosen, picked) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Export result")
        .set_file_name(crate::export::suggested_name(&name, format))
        .add_filter(format.extension().to_uppercase(), &[format.extension()])
        .save_file(move |path| {
            let _ = chosen.send(path);
        });
    let Some(path) = picked.await.ok().flatten() else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|e| e.to_string())?;
    let request = crate::export::ExportRequest {
        connection,
        sql,
        format,
        header,
        path,
    };
    exports
        .export(export_id, &request, move |rows| {
            let _ = on_progress.send(rows);
        })
        .await
        .map(Some)
}

/// Cancels a running export.
///
/// # Errors
///
/// Never; async Tauri commands with state must return a `Result`.
#[tauri::command]
pub async fn export_cancel(
    exports: tauri::State<'_, Arc<crate::export::Exports>>,
    export_id: u64,
) -> Result<(), String> {
    exports.cancel(export_id).await;
    Ok(())
}

/// Sets (or clears, with `schema: None`) a connection's default schema; completion
/// and hover pick it up too.
///
/// # Errors
///
/// Invalid id, a SQLite connection, file or server errors.
#[tauri::command]
pub async fn connection_set_default_schema(
    connections: tauri::State<'_, Arc<Connections>>,
    execution: tauri::State<'_, Arc<Execution>>,
    id: String,
    schema: Option<String>,
) -> Result<(), String> {
    connections.set_default_schema(&id, schema).await?;
    execution.refresh_catalog(&ConnectionId::new(&id)?);
    Ok(())
}

/// Switches a PostgreSQL connection to another database of its server for this
/// run of the app (decision record 0029): a running query is cancelled, and the
/// session closes (its open result, catalog and transaction state go with it).
/// The frontend settles an open transaction first.
///
/// # Errors
///
/// Invalid id, a SQLite connection or an unreadable config.
#[tauri::command]
pub async fn connection_switch_database(
    connections: tauri::State<'_, Arc<Connections>>,
    execution: tauri::State<'_, Arc<Execution>>,
    id: String,
    database: String,
) -> Result<(), String> {
    execution.cancel_connection(&ConnectionId::new(&id)?).await;
    connections.switch_database(&id, &database).await.map(drop)
}

//! querymoon application crate: wires the Tauri runtime together.
//!
//! Keep this file thin glue: logic belongs in modules with their own tests.

#[cfg(feature = "ts")]
pub mod bindings;
pub mod clipboard;
pub mod closing;
pub mod commands;
pub mod config;
pub mod connections;
pub mod ddl;
pub mod editing;
pub mod editor;
pub mod execution;
pub mod export;
pub mod files;
pub mod fonts;
mod history;
pub mod logging;
pub mod password_command;
pub mod passwords;
pub mod paths;
pub mod result_settings;
pub mod runtime_dir;
pub mod search;
pub mod secret_store;
pub mod settings;
pub mod sql_files;
pub mod theme;
pub mod tokens;
pub mod tree_state;
pub mod watcher;
pub mod workspace;

use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

/// Starts the Tauri application. Blocks until the app exits.
///
/// # Panics
///
/// Panics if the Tauri runtime fails to start.
pub fn run() {
    let (runtime, loaded, log) = startup();
    let mut workspace = loaded.info;
    let secrets = secret_store::for_workspace(&mut workspace);
    let connections = Arc::new(connections::Connections::new(
        querymoon_db::store::Store::new(&workspace.working_dir_path),
        loaded.dirs.home.clone(),
        secrets,
        Arc::new(|var| std::env::var(var).ok()),
    ));
    tracing::info!(working_dir = %workspace.working_dir_path.display(), source = ?workspace.working_dir_source, "workspace resolved");
    for _ in &workspace.problems {
        // TOML diagnostics may include the user's input.
        tracing::warn!("workspace configuration problem; see startup banner");
    }
    let title = workspace.window_title();
    let settings_file =
        settings::SettingsFile::new(loaded.dirs.config_file(), workspace.config_file.clone());
    let runtime_path = runtime.as_ref().map(|dir| dir.path().to_path_buf());
    let documents = querymoon_lsp::Documents::new(&workspace.working_dir_path);
    let tree_state = tree_state::TreeStateStore::new(&workspace.working_dir_path);
    let icon_fonts = Arc::new(fonts::IconFonts::default());
    let launch_input = launch_input(
        &loaded.config,
        &loaded.dirs.home,
        &workspace,
        runtime.as_ref(),
        &icon_fonts,
    );
    let editor = Arc::new(editor::Editor::with_log(log.clone()));
    let theme = Arc::new(theme::ThemeState::new(loaded.config.theme.clone()));
    let events: Arc<Mutex<Option<AppHandle>>> = Arc::default();
    let (execution, language) = language_context(
        &connections,
        &documents,
        &loaded.config,
        &loaded.dirs.state,
        Arc::clone(&events),
    );
    let closer = (
        Arc::new(closing::CloseGuard::default()),
        Arc::clone(&editor),
        Arc::clone(&execution),
    );
    let window_closer = closer.clone();

    builder_with_menu()
        .manage(log.clone())
        .manage(workspace)
        .manage(Arc::clone(&editor))
        .manage(icon_fonts)
        .manage(Arc::clone(&connections))
        .manage(Arc::new(clipboard::FileClipboard::default()))
        .manage(documents)
        .manage(execution)
        .manage(Arc::clone(&theme))
        .manage(Arc::new(export::Exports::new(
            Arc::clone(&connections) as Arc<dyn execution::Sessions>
        )))
        .manage(loaded.config.editor.clone())
        .manage(settings_file)
        .manage(tree_state)
        .manage(result_settings_store(
            &loaded.dirs.state,
            &loaded.config.results,
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .invoke_handler(handlers())
        .on_window_event(move |window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && !request_close(window.app_handle(), &window_closer)
            {
                api.prevent_close();
            }
        })
        .setup(move |app| {
            if let Some(window) = app.get_webview_window("main") {
                window.set_title(&title)?;
            }
            let handle = app.handle().clone();
            *events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle.clone());
            publish_log_counts(&handle, &log);
            ask_passwords_in_window(&handle, &connections);
            show_password_commands(&handle, &connections);
            if let Some(dir) = runtime {
                serve_language_server(&handle, dir, language);
            }
            watch_connections(&handle, &connections);
            warm_icon_fonts(&handle);
            start_editor(&handle, editor, launch_input, theme);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building querymoon")
        .run(move |handle, event| on_run_event(handle, &event, &closer, runtime_path.as_deref()));
}

fn startup() -> (
    Option<runtime_dir::RuntimeDir>,
    workspace::Loaded,
    logging::AppLog,
) {
    let var = |key: &str| std::env::var_os(key);
    let runtime = runtime_dir::RuntimeDir::create(var);
    let runtime_error = runtime.as_ref().err().map(ToString::to_string);
    let runtime = runtime.ok();
    let loaded = match workspace::load(var, runtime.as_ref()) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    };
    let log = logging::init(
        std::env::var(logging::LOG_ENV).ok().as_deref(),
        &loaded.dirs.state,
    );
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting querymoon");
    if let Some(err) = runtime_error {
        tracing::warn!("no runtime directory, SQL language features are off: {err}");
    }
    (runtime, loaded, log)
}

fn publish_log_counts(handle: &AppHandle, log: &logging::AppLog) {
    let mut changes = log.subscribe();
    let window = handle.clone();
    tauri::async_runtime::spawn(async move {
        while changes.changed().await.is_ok() {
            let counts = *changes.borrow_and_update();
            let _ = window.emit("log-counts", counts);
        }
    });
}

/// The result panel's copy settings: `[results]` defaults, remembered in `state.toml`.
fn result_settings_store(
    state_dir: &std::path::Path,
    results: &config::ResultsConfig,
) -> Arc<result_settings::ResultSettingsStore> {
    Arc::new(result_settings::ResultSettingsStore::load(
        state_dir.join("state.toml"),
        result_settings::ResultSettings {
            copy_format: results.copy_format,
            header: results.header,
        },
    ))
}

/// The close guard, the editor that saves before closing, and the execution
/// whose open transactions are asked about first.
type Closer = (
    Arc<closing::CloseGuard>,
    Arc<editor::Editor>,
    Arc<execution::Execution>,
);

/// App lifecycle events: exit requests save first, exit removes the runtime dir.
fn on_run_event(
    handle: &AppHandle,
    event: &RunEvent,
    closer: &Closer,
    runtime_path: Option<&std::path::Path>,
) {
    match event {
        // Our Quit menu item (Cmd+Q on macOS); also our own exit after saving
        // (then allowed).
        RunEvent::ExitRequested { api, .. } => {
            if !request_close(handle, closer) {
                api.prevent_exit();
            }
        }
        // Also reached without a request: on macOS, Quit from the Dock or
        // logging out terminates the app directly.
        RunEvent::Exit => {
            let (guard, editor, _) = closer;
            tauri::async_runtime::block_on(guard.last_save(editor.save_and_quit()));
            if let Some(connections) = handle.try_state::<Arc<connections::Connections>>() {
                tauri::async_runtime::block_on(connections.end_password_commands());
            }
            if let Some(path) = runtime_path {
                // The process exits without dropping managed state.
                let _ = std::fs::remove_dir_all(path);
            }
        }
        _ => {}
    }
}

/// The Tauri builder with the app menu and its events (macOS). Linux has no
/// default menu (bar); keep it that way.
fn builder_with_menu() -> tauri::Builder<tauri::Wry> {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(app_menu);
    builder.on_menu_event(|handle, event| on_menu_event(handle, &event))
}

/// Menu id of our own Quit item.
const QUIT_MENU_ID: &str = "querymoon-quit";

/// The macOS app menu: Tauri's default, except that Quit is our own item. The
/// default one terminates the app directly (no exit request, so nothing would
/// be saved); ours requests the exit like closing the window.
#[cfg(target_os = "macos")]
fn app_menu(handle: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::MenuItem;
    let menu = tauri::menu::Menu::default(handle)?;
    let Some(app) = menu
        .items()?
        .into_iter()
        .find_map(|item| item.as_submenu().cloned())
    else {
        tracing::warn!("no app menu; Quit does not save first");
        return Ok(menu);
    };
    let quit = app.items()?.iter().position(|item| {
        item.as_predefined_menuitem()
            .and_then(|p| p.text().ok())
            .is_some_and(|text| text.starts_with("Quit"))
    });
    let Some(position) = quit else {
        tracing::warn!("no Quit item in the app menu; Quit does not save first");
        return Ok(menu);
    };
    let text = format!("Quit {}", handle.package_info().name);
    let item = MenuItem::with_id(handle, QUIT_MENU_ID, text, true, Some("CmdOrCtrl+Q"))?;
    app.remove_at(position)?;
    app.insert(&item, position)?;
    Ok(menu)
}

/// Our Quit item requests the exit (which saves first, see `request_close`).
fn on_menu_event(handle: &AppHandle, event: &tauri::menu::MenuEvent) {
    if event.id() == QUIT_MENU_ID {
        handle.exit(0);
    }
}

/// A window close or app exit request: true if it may proceed now; otherwise
/// the frontend asks about open transactions (and requests the exit again), or
/// Neovim saves first and the app exits afterwards (or stays open, showing in
/// the editor what could not be saved).
fn request_close(handle: &AppHandle, (guard, editor, execution): &Closer) -> bool {
    let editor = Arc::clone(editor);
    let exit = handle.clone();
    let focus = handle.clone();
    let open = execution.open_transactions();
    guard.on_request(
        !open.is_empty(),
        || {
            if let Some(window) = handle.get_webview_window("main") {
                let _ = window.set_focus();
            }
            if let Err(err) = handle.emit(execution::QUIT_TRANSACTIONS_EVENT, open.clone()) {
                tracing::error!("cannot ask about open transactions: {err}");
            }
        },
        async move { editor.save_and_quit().await },
        move || exit.exit(0),
        move || {
            if let Some(window) = focus.get_webview_window("main") {
                let _ = window.set_focus();
            }
        },
    )
}

// Keep the TypeScript command names and Tauri dispatch in lockstep.
macro_rules! register_commands {
    ($($name:ident),+ $(,)?) => {
        #[cfg(feature = "ts")]
        const COMMAND_NAMES: &[&str] = &[$(stringify!($name)),+];

        fn handlers() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
            tauri::generate_handler![$(commands::$name),+]
        }
    };
}

register_commands! {
    workspace_info,
    editor_status,
    editor_settings,
    editor_attach,
    editor_input,
    editor_resize,
    editor_mouse,
    editor_paste,
    editor_restart,
    editor_font_fallbacks,
    editor_active_buffer,
    editor_open_file,
    connection_new_sql_file,
    sql_file_rename,
    sql_file_duplicate,
    sql_file_copy,
    sql_files_paste_plan,
    sql_file_paste,
    tree_copy_name,
    sql_file_modified,
    sql_file_delete,
    ddl_show,
    ddl_copy,
    ddl_new_file,
    ddl_append,
    connections_list,
    connection_children,
    connection_reload_children,
    connection_connect,
    connection_disconnect,
    connection_details,
    connection_save,
    connection_delete,
    connection_test,
    password_requests,
    password_answer,
    password_commands,
    password_command_approve,
    password_command_cancel,
    result_fetch,
    query_cancel,
    catalog_refresh,
    catalog_outline,
    theme_current,
    result_sort,
    result_editability,
    result_prepare_edits,
    result_show_edits,
    result_abort_edits,
    result_settings,
    result_settings_set,
    tree_state,
    tree_state_save,
    copy_rows,
    copy_text,
    pick_sqlite_file,
    result_export,
    export_cancel,
    connection_set_default_schema,
    connection_switch_database,
    session_state,
    session_set_auto_commit,
    transaction_end,
    app_quit,
    log_frontend,
    log_counts,
    log_open,
    settings_load,
    settings_save,
    settings_open_file,
}

/// How to start Neovim, with the querymoon plugin if there is a runtime directory.
fn launch_input(
    config: &config::AppConfig,
    home: &std::path::Path,
    workspace: &workspace::WorkspaceInfo,
    runtime: Option<&runtime_dir::RuntimeDir>,
    icon_fonts: &Arc<fonts::IconFonts>,
) -> editor::LaunchInput {
    editor::LaunchInput {
        configured_nvim: config.nvim.clone(),
        path_var: std::env::var_os("PATH"),
        home: home.to_path_buf(),
        working_dir: workspace.working_dir_path.clone(),
        env: Vec::new(),
        plugin: runtime.map(|dir| editor::PluginSetup {
            runtime: dir.runtime(),
            socket: dir.socket(),
            keymaps: config.keymaps.enabled(),
            icon_fonts: Arc::clone(icon_fonts),
        }),
    }
}

/// Shows password requests in the window (they may come from a run started in
/// Neovim, so the window is focused first).
fn ask_passwords_in_window(handle: &AppHandle, connections: &connections::Connections) {
    let handle = handle.clone();
    connections.on_password_request(Arc::new(move |request| {
        if let Some(window) = handle.get_webview_window("main") {
            let _ = window.set_focus();
        }
        if let Err(err) = handle.emit(passwords::PASSWORD_REQUEST_EVENT, request) {
            tracing::error!("cannot ask for a password: {err}");
        }
    }));
}

/// Shows running password commands in the window. It is not focused: the
/// command may have opened a browser for a login.
fn show_password_commands(handle: &AppHandle, connections: &connections::Connections) {
    let handle = handle.clone();
    connections.on_password_command(Arc::new(move |event| {
        if let Err(err) = handle.emit(tokens::PASSWORD_COMMAND_EVENT, event) {
            tracing::error!("cannot show a password command: {err}");
        }
    }));
}

/// Watches the connections directory: drops stale sessions and tells the
/// frontend to refresh.
fn watch_connections(handle: &AppHandle, connections: &Arc<connections::Connections>) {
    let emitter = handle.clone();
    let shared = Arc::clone(connections);
    let on_change = move || {
        let emitter = emitter.clone();
        let shared = Arc::clone(&shared);
        tauri::async_runtime::spawn(async move {
            shared.reconcile().await;
            if let Err(err) = emitter.emit(connections::CHANGED_EVENT, ()) {
                tracing::error!("cannot publish connection changes: {err}");
            }
        });
    };
    match watcher::watch(connections.store().root(), on_change) {
        Ok(active) => {
            handle.manage(Mutex::new(active));
        }
        Err(err) => tracing::warn!("connections are not watched for changes: {err}"),
    }
}

/// The executor for SQL runs, and the language server's context using it.
fn language_context(
    connections: &Arc<connections::Connections>,
    documents: &querymoon_lsp::Documents,
    config: &config::AppConfig,
    state: &std::path::Path,
    events: Arc<Mutex<Option<AppHandle>>>,
) -> (Arc<execution::Execution>, querymoon_lsp::Context) {
    let execution = execution::Execution::new(
        Arc::clone(connections) as Arc<dyn execution::Sessions>,
        query_event_sink(Arc::clone(&events)),
        config.results.page_size,
        config.results.idle_timeout(),
    )
    .with_history(history::History::new(
        state,
        documents.working_dir(),
        &config.history,
    ))
    .with_reveal(reveal_sink(Arc::clone(&events)))
    .with_session_events(session_sink(events))
    .shared();
    // Weak: the execution holds the connections already.
    let dependant = Arc::downgrade(&execution);
    connections.on_closed(move |id| {
        if let Some(execution) = dependant.upgrade() {
            execution.connection_closed(id);
        }
    });
    let context = querymoon_lsp::Context::new(
        documents.clone(),
        Arc::clone(&execution) as Arc<dyn querymoon_lsp::execute::Executor>,
    );
    (execution, context)
}

/// Forwards query events to the webview once the app handle exists.
fn query_event_sink(handle: Arc<Mutex<Option<AppHandle>>>) -> execution::EventSink {
    Arc::new(move |event| {
        let handle = handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(handle) = handle
            && let Err(err) = handle.emit(execution::QUERY_EVENT, event)
        {
            tracing::error!("cannot publish a query event: {err}");
        }
    })
}

/// Forwards session state changes (auto-commit, transaction) to the webview.
fn session_sink(handle: Arc<Mutex<Option<AppHandle>>>) -> execution::SessionSink {
    Arc::new(move |state| {
        let handle = handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(handle) = handle
            && let Err(err) = handle.emit(execution::SESSION_STATE_EVENT, state)
        {
            tracing::error!("cannot publish a session state: {err}");
        }
    })
}

/// Forwards "reveal in tree" requests to the webview.
fn reveal_sink(handle: Arc<Mutex<Option<AppHandle>>>) -> execution::RevealSink {
    Arc::new(move |target| {
        let handle = handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(handle) = handle
            && let Err(err) = handle.emit(execution::REVEAL_EVENT, target)
        {
            tracing::error!("cannot publish a reveal request: {err}");
        }
    })
}

/// Detects icon fonts in the background so they are ready when the editor asks.
fn warm_icon_fonts(handle: &AppHandle) {
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        handle
            .state::<Arc<fonts::IconFonts>>()
            .get_or_detect(fonts::detect_icon_fallbacks)
            .await;
    });
}

/// Binds the language server socket in the runtime directory. Both live as long
/// as the app (kept in managed state).
fn serve_language_server(
    handle: &AppHandle,
    dir: runtime_dir::RuntimeDir,
    context: querymoon_lsp::Context,
) {
    let socket = dir.socket();
    match tauri::async_runtime::block_on(async {
        querymoon_lsp::socket::LspSocket::bind(&socket, context)
    }) {
        Ok(listener) => {
            tracing::info!(socket = %socket.display(), "language server listening");
            handle.manage(Mutex::new((listener, dir)));
        }
        Err(err) => {
            tracing::warn!("language server unavailable: {err}");
            handle.manage(Mutex::new(dir));
        }
    }
}

/// Configures the editor to publish its status as events and starts Neovim.
fn start_editor(
    handle: &AppHandle,
    editor: Arc<editor::Editor>,
    input: editor::LaunchInput,
    theme: Arc<theme::ThemeState>,
) {
    let themes = handle.clone();
    editor.on_theme(Arc::new(move |colors| {
        if let Err(err) = themes.emit(theme::THEME_EVENT, theme.update(&colors)) {
            tracing::error!("cannot publish the theme: {err}");
        }
    }));
    let buffers = handle.clone();
    editor.on_active_buffer(Arc::new(move |active| {
        if let Err(err) = buffers.emit(editor::ACTIVE_BUFFER_EVENT, active) {
            tracing::error!("cannot publish the active buffer: {err}");
        }
    }));
    let settings = handle.clone();
    editor.on_open_settings(Arc::new(move || {
        if let Err(err) = settings.emit("settings-open", ()) {
            tracing::error!("cannot open the settings: {err}");
        }
    }));
    let emitter = handle.clone();
    let execution = Arc::clone(handle.state::<Arc<execution::Execution>>().inner());
    let reviews = Arc::clone(&execution);
    editor.on_preview_closed(Arc::new(move |id| {
        // A cancelled or replaced review is already gone.
        let _ = reviews.abort_edits(id);
    }));
    editor.configure(
        input,
        Arc::new(move |status| {
            execution.editor_changed(status);
            if let Err(err) = emitter.emit(editor::STATUS_EVENT, status) {
                tracing::error!("cannot publish editor status: {err}");
            }
        }),
    );
    tauri::async_runtime::spawn(async move {
        if let Err(err) = editor.start().await {
            tracing::error!("cannot start editor: {err}");
        }
    });
}

//! Integration tests against a real, headless Neovim (0.13+ must be installed).
//! The user's config, data and state are isolated in a temporary directory.

use querymoon_nvim::discovery::{self, SearchContext};
use querymoon_nvim::session::{self, IgnoreNotifications, LaunchOptions, Session, StartError};
use querymoon_nvim::ui::{PluginEvent, RedrawHandler};
use querymoon_nvim::version;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn system_nvim() -> PathBuf {
    let ctx = SearchContext {
        configured: None,
        path_var: std::env::var_os("PATH"),
        home: std::env::var_os("HOME").map(PathBuf::from),
    };
    discovery::find(&ctx).expect("these tests need Neovim 0.13+ installed")
}

/// Launch options with an isolated XDG environment and the given init.lua.
fn isolated(sandbox: &Path, init_lua: &str) -> LaunchOptions {
    let config = sandbox.join("config");
    std::fs::create_dir_all(config.join("nvim")).unwrap();
    std::fs::write(config.join("nvim/init.lua"), init_lua).unwrap();
    let cwd = sandbox.join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = [
        ("XDG_CONFIG_HOME", config),
        ("XDG_DATA_HOME", sandbox.join("data")),
        ("XDG_STATE_HOME", sandbox.join("state")),
        ("XDG_CACHE_HOME", sandbox.join("cache")),
    ];
    LaunchOptions {
        nvim: system_nvim(),
        cwd,
        width: 80,
        height: 24,
        env: env
            .into_iter()
            .map(|(k, v)| (k.into(), v.into_os_string()))
            .collect(),
    }
}

#[tokio::test]
async fn system_nvim_meets_minimum_version() {
    let found = version::probe(&system_nvim()).await.unwrap();
    assert!(found >= version::MINIMUM, "{found}");
}

#[tokio::test]
async fn starts_attached_in_cwd_with_flag() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(sandbox.path(), "");
    let mut session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    assert!(session.pid().is_some());

    let info = session.info().await.unwrap();
    assert!(info.querymoon_flag);
    assert_eq!(
        info.cwd.canonicalize().unwrap(),
        opts.cwd.canonicalize().unwrap()
    );
    assert!(info.version.starts_with("0.") || info.version.starts_with('1'));
    session.kill().await;
}

#[tokio::test]
async fn user_config_sees_flag() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(
        sandbox.path(),
        "vim.g.flag_seen_by_config = vim.g.querymoon == true",
    );
    let mut session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    // info() waits until Neovim answers, i.e. after startup (and init.lua) ran.
    session.info().await.unwrap();
    let seen = session
        .nvim
        .exec_lua("return vim.g.flag_seen_by_config", vec![])
        .await
        .unwrap();
    assert_eq!(seen.as_bool(), Some(true));
    session.kill().await;
}

/// The font families of every frame that carries font settings, up to the end of
/// startup, and Neovim's built-in `guifont` default.
async fn startup_fonts(init_lua: &str) -> (Vec<Vec<String>>, String) {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(sandbox.path(), init_lua);
    let fonts: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let store = Arc::clone(&fonts);
    let handler = RedrawHandler::new(Arc::new(move |frame| {
        if let Some(font) = frame.font {
            store.lock().unwrap().push(font.families);
        }
    }));
    let mut session = Session::start(&opts, handler).await.unwrap();
    session.info().await.unwrap();
    let default = session
        .nvim
        .exec_lua(
            "return vim.api.nvim_get_option_info2('guifont', {}).default",
            vec![],
        )
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while fonts.lock().unwrap().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no font settings seen"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    session.kill().await;
    let seen = fonts.lock().unwrap().clone();
    (seen, default.as_str().unwrap().to_owned())
}

#[tokio::test]
async fn the_built_in_guifont_default_never_reaches_a_frame() {
    let (fonts, _) = startup_fonts("").await;
    assert!(fonts.iter().all(Vec::is_empty), "{fonts:?}");
}

#[tokio::test]
async fn a_guifont_equal_to_the_built_in_default_is_kept() {
    let (fonts, default) =
        startup_fonts("vim.o.guifont = vim.api.nvim_get_option_info2('guifont', {}).default").await;
    let (families, _) = querymoon_nvim::style::parse_guifont(&default);
    assert_ne!(families, Vec::<String>::new());
    assert_eq!(fonts.last(), Some(&families));
}

/// A config that prints more lines than fit in the grid: Neovim waits at
/// "-- More --" during startup (#126).
const MORE_PROMPT_CONFIG: &str = r#"for i = 1, 200 do print("line " .. i) end"#;

#[tokio::test]
async fn a_startup_prompt_is_reported_until_the_user_answers_it() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(sandbox.path(), MORE_PROMPT_CONFIG);
    let mut session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    let prompts = Arc::new(Mutex::new(0usize));
    let seen = Arc::clone(&prompts);
    let nvim = session.nvim.clone();
    let answer = tokio::spawn(async move {
        // The user answers once the editor shows the prompt: to the end of the
        // messages, then ENTER ("q" would interrupt the rest of startup).
        while *seen.lock().unwrap() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        nvim.input("G<CR>").await.unwrap();
    });
    let counter = Arc::clone(&prompts);
    // Longer at the prompt than the timeout: time at a prompt does not count.
    let info = session::await_past_prompts(
        &session.nvim,
        session.info(),
        Duration::from_millis(100),
        || *counter.lock().unwrap() += 1,
    )
    .await
    .expect("answered after the prompt")
    .unwrap();
    assert!(info.querymoon_flag);
    assert!(*prompts.lock().unwrap() > 0);
    answer.await.unwrap();
    session.kill().await;
}

#[tokio::test]
async fn a_busy_neovim_times_out_without_a_prompt() {
    let sandbox = tempfile::tempdir().unwrap();
    // Busy (not at a prompt) for longer than the timeout.
    let opts = isolated(sandbox.path(), "vim.uv.sleep(3000)");
    let mut session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    let mut prompts = 0;
    let err = session::await_past_prompts(
        &session.nvim,
        session.info(),
        Duration::from_millis(400),
        || prompts += 1,
    )
    .await
    .unwrap_err();
    assert_eq!(err, "nvim did not answer within 400ms");
    assert_eq!(prompts, 0);
    session.kill().await;
}

#[tokio::test]
async fn missing_binary_fails_to_spawn() {
    let sandbox = tempfile::tempdir().unwrap();
    let mut opts = isolated(sandbox.path(), "");
    opts.nvim = PathBuf::from("/nonexistent/nvim");
    let Err(err) = Session::start(&opts, IgnoreNotifications).await else {
        panic!("start should fail");
    };
    assert!(matches!(err, StartError::Spawn(_)), "{err:?}");
}

#[tokio::test]
async fn typed_text_appears_in_grid() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(sandbox.path(), "");
    let frames = Arc::new(Mutex::new(0usize));
    let counter = Arc::clone(&frames);
    let handler = RedrawHandler::new(Arc::new(move |_| *counter.lock().unwrap() += 1));
    let grid = handler.grid();
    let mut session = Session::start(&opts, handler).await.unwrap();
    session.nvim.input("ihello<Esc>").await.unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let (size, first_row) = {
            let g = grid.lock().unwrap();
            (g.size(), g.row_text(0))
        };
        if first_row.starts_with("hello") {
            assert_eq!(size, (80, 24));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "text never appeared; row 0 = {first_row:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(*frames.lock().unwrap() > 0);
    session.kill().await;
}

#[tokio::test]
async fn reports_a_clean_quit() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(sandbox.path(), "");
    let session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    let exited = session.exited();
    // :qa ends Neovim; the request itself may fail as the connection closes.
    let _ = session.nvim.command("qa!").await;
    let info = tokio::time::timeout(Duration::from_secs(10), exited)
        .await
        .unwrap();
    assert!(info.is_clean(), "{info:?}");
}

#[tokio::test]
async fn reports_a_crash() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(sandbox.path(), "");
    let session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    let pid = session.pid().unwrap();
    let exited = session.exited();
    std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap();
    let info = tokio::time::timeout(Duration::from_secs(10), exited)
        .await
        .unwrap();
    assert_eq!(info.signal, Some(9), "{info:?}");
    assert!(!info.is_clean());
}

#[tokio::test]
async fn dropping_the_session_kills_neovim() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(sandbox.path(), "");
    let session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    let exited = session.exited();
    drop(session);
    let info = tokio::time::timeout(Duration::from_secs(10), exited)
        .await
        .unwrap();
    assert!(!info.is_clean(), "{info:?}");
}

/// Like `isolated`, plus the querymoon plugin runtime in `QUERYMOON_RUNTIME`.
fn with_plugin(sandbox: &Path, init_lua: &str) -> LaunchOptions {
    let mut opts = isolated(sandbox, init_lua);
    let runtime = sandbox.join("runtime");
    querymoon_nvim::runtime::write(&runtime).unwrap();
    opts.env
        .push(("QUERYMOON_RUNTIME".into(), runtime.into_os_string()));
    opts
}

type Events = Arc<Mutex<Vec<PluginEvent>>>;

fn recording_handler() -> (RedrawHandler, Events) {
    let events: Events = Arc::default();
    let store = Arc::clone(&events);
    let handler = RedrawHandler::new(Arc::new(|_| {}))
        .with_events(Arc::new(move |e| store.lock().unwrap().push(e)));
    (handler, events)
}

async fn wait_for_event(events: &Events, pred: impl Fn(&PluginEvent) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !events.lock().unwrap().iter().any(&pred) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "event not seen; got {:?}",
            events.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn current_buffer(session: &Session) -> String {
    session
        .nvim
        .exec_lua("return vim.api.nvim_buf_get_name(0)", vec![])
        .await
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn plugin_reports_buffers_and_opens_files() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = with_plugin(sandbox.path(), "");
    let (handler, events) = recording_handler();
    let mut session = Session::start(&opts, handler).await.unwrap();
    session.info().await.unwrap();
    session
        .attach_plugin(&sandbox.path().join("lsp.sock"), &opts.cwd, &[], false)
        .await
        .unwrap();
    wait_for_event(&events, |e| {
        matches!(e, PluginEvent::BufEnter { path: None, .. })
    })
    .await;

    let file = opts.cwd.join("my file.sql");
    std::fs::write(&file, "select 1").unwrap();
    session.open_file(&file).await.unwrap();
    assert_eq!(
        Path::new(&current_buffer(&session).await)
            .canonicalize()
            .unwrap(),
        file.canonicalize().unwrap()
    );
    wait_for_event(&events, |e| {
        matches!(e, PluginEvent::BufEnter { path: Some(p), filetype, .. }
            if p.ends_with("my file.sql") && filetype == "sql")
    })
    .await;
    session.kill().await;
}

#[tokio::test]
async fn start_screens_give_way_to_an_empty_buffer_without_welcome_page() {
    let sandbox = tempfile::tempdir().unwrap();
    // Like snacks.nvim: a dashboard opened right after the UI attached. The
    // welcome page is turned off (tests/welcome.rs covers it).
    let opts = with_plugin(
        sandbox.path(),
        r#"vim.g.querymoon_welcome = false
        vim.api.nvim_create_autocmd("UIEnter", { callback = function()
          vim.schedule(function()
            local b = vim.api.nvim_create_buf(false, true)
            vim.api.nvim_set_current_buf(b)
            vim.bo[b].filetype = "snacks_dashboard"
            vim.g.dashboard_buf = b
          end)
        end })"#,
    );
    let (handler, _) = recording_handler();
    let mut session = Session::start(&opts, handler).await.unwrap();
    session.info().await.unwrap();
    session
        .attach_plugin(&sandbox.path().join("lsp.sock"), &opts.cwd, &[], false)
        .await
        .unwrap();
    let probe = "return { vim.bo.filetype, vim.api.nvim_buf_get_name(0), \
                 vim.g.dashboard_buf ~= nil and vim.api.nvim_buf_is_valid(vim.g.dashboard_buf), \
                 vim.api.nvim_get_current_buf() }";
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let state = session.nvim.exec_lua(probe, vec![]).await.unwrap();
        let state = state.as_array().unwrap();
        let filetype = state[0].as_str().unwrap();
        if filetype.is_empty() && state[2].as_bool() == Some(false) {
            assert_eq!(state[1].as_str(), Some(""));
            // Back on Neovim's own first buffer, no extra one.
            assert_eq!(state[3].as_u64(), Some(1));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "start screen still shown: {state:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    session.kill().await;
}

#[tokio::test]
async fn user_config_can_customize_opening() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = with_plugin(
        sandbox.path(),
        "require('querymoon').setup({ open = function(path) vim.g.opened = path end })",
    );
    let (handler, _) = recording_handler();
    let mut session = Session::start(&opts, handler).await.unwrap();
    session.info().await.unwrap();
    session
        .attach_plugin(&sandbox.path().join("lsp.sock"), &opts.cwd, &[], false)
        .await
        .unwrap();
    session
        .open_file(Path::new("/some/where.sql"))
        .await
        .unwrap();
    let opened = session
        .nvim
        .exec_lua("return vim.g.opened", vec![])
        .await
        .unwrap();
    assert_eq!(opened.as_str(), Some("/some/where.sql"));
    session.kill().await;
}

#[tokio::test]
async fn attach_survives_a_runtimepath_reset() {
    let sandbox = tempfile::tempdir().unwrap();
    // Like lazy.nvim's default: runtimepath reset to (roughly) $VIMRUNTIME.
    let opts = with_plugin(sandbox.path(), "vim.opt.rtp = { vim.env.VIMRUNTIME }");
    let (handler, events) = recording_handler();
    let mut session = Session::start(&opts, handler).await.unwrap();
    session.info().await.unwrap();
    session
        .attach_plugin(&sandbox.path().join("lsp.sock"), &opts.cwd, &[], false)
        .await
        .unwrap();
    wait_for_event(&events, |e| matches!(e, PluginEvent::BufEnter { .. })).await;
    session.kill().await;
}

#[tokio::test]
async fn health_check_reports_attach_state() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = with_plugin(sandbox.path(), "");
    let (handler, _) = recording_handler();
    let mut session = Session::start(&opts, handler).await.unwrap();
    session.info().await.unwrap();
    session
        .attach_plugin(&sandbox.path().join("lsp.sock"), &opts.cwd, &[], false)
        .await
        .unwrap();
    session.nvim.command("checkhealth querymoon").await.unwrap();
    // The report is filled in asynchronously.
    let read = r#"
for _, buf in ipairs(vim.api.nvim_list_bufs()) do
  if vim.bo[buf].filetype == "checkhealth" then
    return table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "\n")
  end
end
return ""
"#;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let report = loop {
        let text = session.nvim.exec_lua(read, vec![]).await.unwrap();
        let text = text.as_str().unwrap_or_default().to_owned();
        if text.contains("language server") || tokio::time::Instant::now() > deadline {
            break querymoon_nvim::Value::from(text);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let report = report.as_str().unwrap();
    assert!(report.contains("querymoon"), "{report}");
    assert!(report.contains("language server socket"), "{report}");
    assert!(!report.contains("ERROR"), "{report}");
    session.kill().await;
}

#[tokio::test]
async fn attach_without_runtime_fails_clearly() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(sandbox.path(), "");
    let mut session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    session.info().await.unwrap();
    let err = session
        .attach_plugin(&sandbox.path().join("lsp.sock"), &opts.cwd, &[], false)
        .await
        .unwrap_err();
    assert!(err.contains("querymoon plugin"), "{err}");
    session.kill().await;
}

#[tokio::test]
async fn virtual_diagnostic_lines_reach_the_grid() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = isolated(
        sandbox.path(),
        "vim.diagnostic.config({ virtual_text = false, virtual_lines = { current_line = true } })",
    );
    let handler = RedrawHandler::new(Arc::new(|_| {}));
    let grid = handler.grid();
    let mut session = Session::start(&opts, handler).await.unwrap();
    session
        .nvim
        .exec_lua(
            r#"
vim.api.nvim_buf_set_lines(0, 0, -1, false, { "select * frm t;", "select 2;" })
local ns = vim.api.nvim_create_namespace("test")
vim.diagnostic.set(ns, 0, {
  { lnum = 0, col = 9, end_col = 12, message = "syntax error near frm", severity = vim.diagnostic.severity.ERROR },
})
vim.api.nvim_win_set_cursor(0, { 1, 0 })
-- no CursorMoved: the diagnostic arrives while the cursor is already there
"#,
            vec![],
        )
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let rows: Vec<String> = {
            let g = grid.lock().unwrap();
            (0..4).map(|r| g.row_text(r)).collect()
        };
        if rows.iter().any(|r| r.contains("syntax error near frm")) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "virtual line never appeared: {rows:#?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    session.kill().await;
}

#[tokio::test]
async fn plugin_reports_the_colorscheme() {
    let sandbox = tempfile::tempdir().unwrap();
    let opts = with_plugin(sandbox.path(), "");
    let (handler, events) = recording_handler();
    let mut session = Session::start(&opts, handler).await.unwrap();
    session.info().await.unwrap();
    session
        .attach_plugin(&sandbox.path().join("lsp.sock"), &opts.cwd, &[], false)
        .await
        .unwrap();
    // Once on attach, with the groups the app needs.
    wait_for_event(&events, |e| {
        matches!(e, PluginEvent::Theme { groups, .. }
            if groups.iter().any(|(name, fg, _)| name == "Normal" && fg.is_some())
                && groups.len() == 14)
    })
    .await;
    // Again when the colorscheme or 'background' changes.
    session.nvim.command("colorscheme habamax").await.unwrap();
    session.nvim.command("set background=light").await.unwrap();
    wait_for_event(
        &events,
        |e| matches!(e, PluginEvent::Theme { background, .. } if background == "light"),
    )
    .await;
    session.kill().await;
}

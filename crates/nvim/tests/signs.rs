//! Signs for the statements of a run (`querymoon/runState`), against a real
//! headless Neovim (0.13+) with the plugin loaded. The user's config, data and
//! state are isolated in a temporary directory.

use querymoon_nvim::discovery::{self, SearchContext};
use querymoon_nvim::session::{IgnoreNotifications, LaunchOptions, Session};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn options(sandbox: &Path, init_lua: &str) -> LaunchOptions {
    let config = sandbox.join("config");
    std::fs::create_dir_all(config.join("nvim")).unwrap();
    std::fs::write(config.join("nvim/init.lua"), init_lua).unwrap();
    let cwd = sandbox.join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let runtime = sandbox.join("runtime");
    querymoon_nvim::runtime::write(&runtime).unwrap();
    let ctx = SearchContext {
        configured: None,
        path_var: std::env::var_os("PATH"),
        home: std::env::var_os("HOME").map(PathBuf::from),
    };
    let env = [
        ("XDG_CONFIG_HOME", config),
        ("XDG_DATA_HOME", sandbox.join("data")),
        ("XDG_STATE_HOME", sandbox.join("state")),
        ("XDG_CACHE_HOME", sandbox.join("cache")),
        ("QUERYMOON_RUNTIME", runtime),
    ];
    LaunchOptions {
        nvim: discovery::find(&ctx).expect("these tests need Neovim 0.13+ installed"),
        cwd,
        width: 80,
        height: 24,
        env: env
            .into_iter()
            .map(|(k, v)| (k.into(), v.into_os_string()))
            .collect(),
    }
}

/// Starts Neovim with `init_lua`, attaches the plugin and opens a buffer with `TEXT`.
async fn start(sandbox: &Path, init_lua: &str, nerd_font: bool) -> Session {
    let opts = options(sandbox, init_lua);
    let session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    session.info().await.unwrap();
    session
        .attach_plugin(&sandbox.join("lsp.sock"), &opts.cwd, &[], nerd_font)
        .await
        .unwrap();
    lua(
        &session,
        &format!(
            "vim.cmd.enew() vim.api.nvim_buf_set_lines(0, 0, -1, false, vim.split({TEXT:?}, '\\n')) return true"
        ),
    )
    .await;
    session
}

const TEXT: &str = "select 1;\nselect 'ä',\n  2;\nselect 3;";

/// Runs Lua and returns its result, JSON-encoded on the Neovim side.
async fn lua(session: &Session, code: &str) -> Value {
    let wrapped = format!("return vim.json.encode((function() {code} end)())");
    let encoded = session.nvim.exec_lua(&wrapped, vec![]).await.unwrap();
    serde_json::from_str(encoded.as_str().unwrap()).unwrap()
}

/// Sends a run state for the current buffer (positions in UTF-16).
async fn update(session: &Session, params: &Value) {
    lua(
        session,
        &format!(
            "require('querymoon.signs').update(0, vim.json.decode({:?}), 'utf-16') return true",
            params.to_string()
        ),
    )
    .await;
}

fn range(start: (u32, u32), end: (u32, u32)) -> Value {
    json!({"start": {"line": start.0, "character": start.1}, "end": {"line": end.0, "character": end.1}})
}

/// A run of the three statements of `TEXT` in the given states.
fn run(id: u64, states: [&str; 3]) -> Value {
    let ranges = [
        range((0, 0), (0, 8)),
        range((1, 0), (2, 3)),
        range((3, 0), (3, 8)),
    ];
    json!({
        "uri": "file:///q.sql",
        "run": id,
        "statements": ranges.iter().zip(states).map(|(r, s)| json!({"range": r, "state": s})).collect::<Vec<_>>(),
    })
}

/// The signs: [row, text, highlight group, state].
async fn signs(session: &Session) -> Value {
    lua(session, "return require('querymoon.signs')._signs(0)").await
}

async fn spinning(session: &Session) -> bool {
    lua(session, "return require('querymoon.signs')._spinning()")
        .await
        .as_bool()
        .unwrap()
}

/// Polls until the signs are `expected`.
async fn wait_for_signs(session: &Session, expected: &Value) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let current = signs(session).await;
        if &current == expected {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "signs stayed {current}, expected {expected}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn signs_follow_the_states_of_a_run() {
    let sandbox = tempfile::tempdir().unwrap();
    let session = start(sandbox.path(), "", false).await;

    update(&session, &run(5, ["running", "queued", "queued"])).await;
    let shown = signs(&session).await;
    assert_eq!(shown[0][2], "QuerymoonSignRunning");
    assert_eq!(shown[0][3], "running");
    assert_eq!(shown[1], json!([1, "○", "QuerymoonSignQueued", "queued"]));
    assert_eq!(shown[2], json!([3, "○", "QuerymoonSignQueued", "queued"]));
    assert!(spinning(&session).await);
    // The spinner moves on.
    let first = shown[0][1].clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while signs(&session).await[0][1] == first {
        assert!(tokio::time::Instant::now() < deadline, "spinner stuck");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    update(&session, &run(5, ["ok", "failed", "skipped"])).await;
    assert_eq!(
        signs(&session).await,
        json!([
            [0, "✓", "QuerymoonSignOk", "ok"],
            [1, "✗", "QuerymoonSignFailed", "failed"],
            [3, "⊘", "QuerymoonSignSkipped", "skipped"]
        ])
    );
    assert!(!spinning(&session).await);

    // Highlight groups link to diagnostic signs by default.
    let link = lua(
        &session,
        "return vim.api.nvim_get_hl(0, { name = 'QuerymoonSignFailed' }).link",
    )
    .await;
    assert_eq!(link, "DiagnosticSignError");

    // A line added above moves the signs; editing a statement drops its sign.
    lua(
        &session,
        "vim.api.nvim_buf_set_lines(0, 0, 0, false, { '-- top' }) return true",
    )
    .await;
    lua(
        &session,
        "vim.api.nvim_buf_set_text(0, 2, 8, 2, 8, { 'x' }) return true",
    )
    .await;
    wait_for_signs(
        &session,
        &json!([
            [1, "✓", "QuerymoonSignOk", "ok"],
            [4, "⊘", "QuerymoonSignSkipped", "skipped"]
        ]),
    )
    .await;
    // Typing right after or right before a statement changes it too.
    lua(
        &session,
        "vim.api.nvim_buf_set_text(0, 1, 8, 1, 8, { '0' }) return true",
    )
    .await;
    wait_for_signs(
        &session,
        &json!([[4, "⊘", "QuerymoonSignSkipped", "skipped"]]),
    )
    .await;
    lua(
        &session,
        "vim.api.nvim_buf_set_text(0, 4, 0, 4, 0, { 'x' }) return true",
    )
    .await;
    wait_for_signs(&session, &json!([])).await;

    // Late news of an older run is ignored; a newer run replaces the signs.
    update(&session, &run(4, ["ok", "ok", "ok"])).await;
    assert_eq!(signs(&session).await, json!([]));
    update(
        &session,
        &json!({"uri": "file:///q.sql", "run": 6, "statements": [
            {"range": range((0, 0), (0, 6)), "state": "ok"},
            {"range": null, "state": "ok"},
        ]}),
    )
    .await;
    assert_eq!(
        signs(&session).await,
        json!([[0, "✓", "QuerymoonSignOk", "ok"]])
    );
}

#[tokio::test]
async fn glyphs_come_from_the_config_or_a_nerd_font_and_signs_can_be_off() {
    let sandbox = tempfile::tempdir().unwrap();
    let init = r#"require("querymoon").setup({ signs = { ok = "Y", running = { "a", "b" } } })"#;
    let session = start(sandbox.path(), init, true).await;
    update(&session, &run(1, ["ok", "running", "failed"])).await;
    let shown = signs(&session).await;
    assert_eq!(shown[0][1], "Y");
    assert!(["a", "b"].contains(&shown[1][1].as_str().unwrap()));
    // Not configured: the Nerd Font icon (nf-fa-times).
    assert_eq!(shown[2][1], "\u{f00d}");

    lua(
        &session,
        "require('querymoon').setup({ signs = false }) return true",
    )
    .await;
    assert_eq!(signs(&session).await, json!([]));
    update(&session, &run(2, ["ok", "ok", "ok"])).await;
    assert_eq!(signs(&session).await, json!([]));
    assert!(!spinning(&session).await);
}

#[tokio::test]
async fn edits_in_one_tick_are_all_noticed() {
    let sandbox = tempfile::tempdir().unwrap();
    let session = start(sandbox.path(), "", false).await;
    update(&session, &run(1, ["ok", "ok", "ok"])).await;
    // Bottom-up, like a formatter: the last statement changes, then lines are
    // added above it, before the plugin gets to look.
    lua(
        &session,
        "vim.api.nvim_buf_set_text(0, 3, 7, 3, 8, { '99' }) \
         vim.api.nvim_buf_set_lines(0, 0, 0, false, { '--', '--', '--', '--', '--' }) \
         return true",
    )
    .await;
    wait_for_signs(
        &session,
        &json!([
            [5, "✓", "QuerymoonSignOk", "ok"],
            [6, "✓", "QuerymoonSignOk", "ok"]
        ]),
    )
    .await;
}

#[tokio::test]
async fn the_spinner_stops_with_the_buffer() {
    let sandbox = tempfile::tempdir().unwrap();
    let session = start(sandbox.path(), "", false).await;
    update(&session, &run(1, ["running", "queued", "queued"])).await;
    assert!(spinning(&session).await);
    lua(&session, "vim.cmd('bdelete!') return true").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while spinning(&session).await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the spinner kept going"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

//! The welcome page, messages for running SQL where it cannot run, and the run
//! and format requests sent to the language server, against a real headless Neovim
//! (0.13+). The user's config, data and state are isolated in a temporary
//! directory.

use querymoon_nvim::Value;
use querymoon_nvim::discovery::{self, SearchContext};
use querymoon_nvim::session::{IgnoreNotifications, LaunchOptions, Session};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Records `vim.notify` messages in `vim.g.notes` (before the user's init).
const RECORD_NOTIFY: &str = r"
vim.g.notes = {}
vim.notify = function(msg)
  local notes = vim.g.notes
  table.insert(notes, msg)
  vim.g.notes = notes
end
";

const KEYMAPS: &[(&str, &str)] = &[
    ("statement", "<C-CR>"),
    ("selection", "<C-CR>"),
    ("file", "<F5>"),
];

fn options(sandbox: &Path, init_lua: &str) -> LaunchOptions {
    let config = sandbox.join("config");
    std::fs::create_dir_all(config.join("nvim")).unwrap();
    std::fs::write(
        config.join("nvim/init.lua"),
        format!("{RECORD_NOTIFY}\n{init_lua}"),
    )
    .unwrap();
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

/// Starts Neovim with the given init.lua and attaches the plugin.
async fn start(sandbox: &Path, init_lua: &str) -> (Session, PathBuf) {
    start_with_keys(sandbox, init_lua, KEYMAPS).await
}

async fn start_with_keys(
    sandbox: &Path,
    init_lua: &str,
    keys: &[(&str, &str)],
) -> (Session, PathBuf) {
    let opts = options(sandbox, init_lua);
    let session = Session::start(&opts, IgnoreNotifications).await.unwrap();
    session.info().await.unwrap();
    let keymaps: Vec<(String, String)> = keys
        .iter()
        .map(|(a, k)| ((*a).to_owned(), (*k).to_owned()))
        .collect();
    session
        .attach_plugin(&sandbox.join("lsp.sock"), &opts.cwd, &keymaps, false)
        .await
        .unwrap();
    (session, opts.cwd)
}

async fn lua(session: &Session, code: &str) -> Value {
    session.nvim.exec_lua(code, vec![]).await.unwrap()
}

/// Polls `code` until it returns true.
async fn wait_for(session: &Session, what: &str, code: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while lua(session, code).await.as_bool() != Some(true) {
        assert!(tokio::time::Instant::now() < deadline, "never saw {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn notes(session: &Session) -> Vec<String> {
    lua(session, "return vim.g.notes")
        .await
        .as_array()
        .map_or_else(Vec::new, |a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
}

/// Waits until `count` notes mention that the buffer is not a SQL file.
async fn wait_for_not_a_sql_file(session: &Session, count: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let notes = notes(session).await;
        let seen = notes
            .iter()
            .filter(|n| n.contains("not a SQL file of a connection") && n.contains("New SQL file"))
            .count();
        if seen >= count {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected {count} messages, got {notes:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn bundled_help_resolves_topics_links_commands_and_mappings() {
    let dir = tempfile::tempdir().unwrap();
    let (mut session, _) = start(dir.path(), "").await;
    lua(
        &session,
        r"
        local function lookup(tag)
          vim.cmd.help(tag)
          local path = vim.env.QUERYMOON_RUNTIME .. '/doc/querymoon.txt'
          assert(vim.fn.resolve(vim.fn.expand('%:p')) == vim.fn.resolve(path), tag)
          assert(vim.api.nvim_get_current_line():find('*' .. tag .. '*', 1, true), tag)
        end
        lookup('querymoon')
        local lines = vim.api.nvim_buf_get_lines(0, 0, -1, false)
        lookup('querymoon-grid')
        lookup(':QuerymoonRun')
        for _, line in ipairs(lines) do
          for tag in line:gmatch('|([^|]+)|') do
            lookup(tag)
          end
        end
        for name in pairs(vim.api.nvim_get_commands({})) do
          if vim.startswith(name, 'Querymoon') then lookup(':' .. name) end
        end
        for _, mode in ipairs({'n', 'x'}) do
          for _, map in ipairs(vim.api.nvim_get_keymap(mode)) do
            if vim.startswith(map.lhs, '<Plug>(querymoon-') then lookup(map.lhs) end
          end
        end
    ",
    )
    .await;
    session.kill().await;
}

const IS_WELCOME: &str = "return vim.bo.filetype == 'querymoon_welcome'";

#[tokio::test]
async fn welcome_page_replaces_the_blank_start_buffer() {
    let sandbox = tempfile::tempdir().unwrap();
    let (mut session, cwd) = start(sandbox.path(), "").await;
    wait_for(&session, "the welcome page", IS_WELCOME).await;

    let probe = lua(
        &session,
        "local b = vim.api.nvim_get_current_buf()
         return { vim.bo.buftype, vim.bo.bufhidden, vim.bo.modifiable, vim.bo.swapfile,
                  vim.bo.buflisted, vim.bo.modified,
                  table.concat(vim.api.nvim_buf_get_lines(b, 0, -1, false), '\\n'),
                  vim.api.nvim_buf_is_valid(1),
                  #vim.fn.getbufinfo({ buflisted = 1 }),
                  #require('querymoon.save').pending(),
                  pcall(vim.api.nvim_buf_set_lines, b, 0, -1, false, { 'x' }) }",
    )
    .await;
    let probe = probe.as_array().unwrap();
    assert_eq!(probe[0].as_str(), Some("nofile"));
    assert_eq!(probe[1].as_str(), Some("wipe"));
    assert_eq!(probe[2].as_bool(), Some(false), "not modifiable");
    assert_eq!(probe[3].as_bool(), Some(false), "no swap file");
    assert_eq!(probe[4].as_bool(), Some(false), "not listed");
    assert_eq!(probe[5].as_bool(), Some(false), "not modified");
    let text = probe[6].as_str().unwrap();
    assert!(text.contains("connections/<id>/sql/"), "{text}");
    assert!(text.contains("New SQL file"), "{text}");
    // The configured keymaps, aligned; unconfigured actions left out.
    assert!(
        text.contains("  <C-CR>  run the statement under the cursor\n"),
        "{text}"
    );
    assert!(text.contains("  <F5>    run the whole file\n"), "{text}");
    assert!(!text.contains("cancel the running SQL"), "{text}");
    assert!(
        text.contains(":QuerymoonHistory  insert previous SQL"),
        "{text}"
    );
    assert!(text.contains(":QuerymoonRun"), "{text}");
    assert!(text.contains(":QuerymoonSettings"), "{text}");
    assert!(text.contains(":QuerymoonCommit"), "{text}");
    assert!(text.contains("vim.g.querymoon_welcome = false"), "{text}");
    assert!(text.contains(":help querymoon"), "{text}");
    assert!(text.contains("README"), "{text}");
    assert_eq!(probe[7].as_bool(), Some(false), "the blank buffer is gone");
    assert_eq!(probe[8].as_u64(), Some(0), "no listed buffers");
    assert_eq!(probe[9].as_u64(), Some(0), "nothing to save on close");
    assert_eq!(probe[10].as_bool(), Some(false), "cannot be edited");

    // Running here explains why nothing runs: keymaps and commands.
    session.nvim.input("<F5>").await.unwrap();
    wait_for_not_a_sql_file(&session, 1).await;
    lua(&session, "vim.cmd('QuerymoonRun')").await;
    wait_for_not_a_sql_file(&session, 2).await;

    // Opening a file from the tree replaces it in the same window.
    let window = lua(&session, "return vim.api.nvim_get_current_win()").await;
    let welcome = lua(&session, "return vim.api.nvim_get_current_buf()").await;
    let file = cwd.join("q.sql");
    std::fs::write(&file, "select 1").unwrap();
    session.open_file(&file).await.unwrap();
    let after = session
        .nvim
        .exec_lua(
            "local welcome = ...
             return { vim.api.nvim_get_current_win(), vim.api.nvim_buf_is_valid(welcome),
                      vim.api.nvim_buf_get_name(0), #vim.api.nvim_list_wins() }",
            vec![welcome],
        )
        .await
        .unwrap();
    let after = after.as_array().unwrap();
    assert_eq!(after[0], window);
    assert_eq!(after[1].as_bool(), Some(false), "the welcome page is wiped");
    assert!(after[2].as_str().unwrap().ends_with("q.sql"));
    assert_eq!(after[3].as_u64(), Some(1));
    session.kill().await;
}

#[tokio::test]
async fn welcome_lists_configured_plan_keys_and_both_commands() {
    for keys in [
        &[("explain", "<C-F5>"), ("explain_analyze", "<C-S-F5>")][..],
        &[("explain", "<F8>")],
    ] {
        let sandbox = tempfile::tempdir().unwrap();
        let (mut session, _) = start_with_keys(sandbox.path(), "", keys).await;
        wait_for(&session, "the welcome page", IS_WELCOME).await;
        let lines = lua(
            &session,
            r"return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\n')",
        )
        .await;
        let text = lines.as_str().unwrap();
        assert!(
            text.contains(":QuerymoonExplain  :QuerymoonExplainAnalyze"),
            "{text}"
        );
        let estimate = text
            .lines()
            .find(|line| line.contains("estimated plan"))
            .unwrap();
        assert!(estimate.trim_start().starts_with(keys[0].1), "{text}");
        if keys.len() == 2 {
            assert!(
                text.contains("<C-S-F5>  execute a read-only query"),
                "{text}"
            );
        } else {
            assert!(
                !text.contains("actual plan") && !text.contains("<C-F5>"),
                "{text}"
            );
        }
        session.kill().await;
    }
}

#[tokio::test]
async fn welcome_page_can_be_turned_off() {
    let sandbox = tempfile::tempdir().unwrap();
    let (mut session, _) = start(sandbox.path(), "vim.g.querymoon_welcome = false").await;
    let state = lua(
        &session,
        "return { vim.api.nvim_get_current_buf(), vim.bo.filetype, vim.bo.buftype }",
    )
    .await;
    let state = state.as_array().unwrap();
    assert_eq!(state[0].as_u64(), Some(1), "Neovim's own first buffer");
    assert_eq!(state[1].as_str(), Some(""));
    assert_eq!(state[2].as_str(), Some(""));
    session.kill().await;
}

#[tokio::test]
async fn welcome_page_leaves_a_buffer_with_content_alone() {
    let sandbox = tempfile::tempdir().unwrap();
    let (mut session, _) = start(
        sandbox.path(),
        "vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'mine' })",
    )
    .await;
    let state = lua(
        &session,
        "return { vim.api.nvim_get_current_buf(), vim.api.nvim_get_current_line() }",
    )
    .await;
    let state = state.as_array().unwrap();
    assert_eq!(state[0].as_u64(), Some(1));
    assert_eq!(state[1].as_str(), Some("mine"));
    session.kill().await;
}

#[tokio::test]
async fn start_screens_give_way_to_the_welcome_page() {
    let sandbox = tempfile::tempdir().unwrap();
    // Like snacks.nvim: a dashboard opened right after the UI attached.
    let (mut session, _) = start(
        sandbox.path(),
        r#"vim.api.nvim_create_autocmd("UIEnter", { callback = function()
          vim.schedule(function()
            local b = vim.api.nvim_create_buf(false, true)
            vim.api.nvim_set_current_buf(b)
            vim.bo[b].filetype = "snacks_dashboard"
            vim.g.dashboard_buf = b
          end)
        end })"#,
    )
    .await;
    wait_for(
        &session,
        "the welcome page instead of the dashboard",
        "return vim.bo.filetype == 'querymoon_welcome'
           and vim.g.dashboard_buf ~= nil and not vim.api.nvim_buf_is_valid(vim.g.dashboard_buf)
           and #vim.fn.getbufinfo({ buflisted = 1 }) == 0",
    )
    .await;
    session.kill().await;
}

#[tokio::test]
async fn running_outside_a_sql_file_says_why() {
    let sandbox = tempfile::tempdir().unwrap();
    let (mut session, cwd) = start(sandbox.path(), "vim.g.querymoon_welcome = false").await;
    // The blank start buffer, even as SQL: it has no file, so no connection.
    lua(
        &session,
        "vim.bo.filetype = 'sql'; vim.cmd('QuerymoonRunFile')",
    )
    .await;
    wait_for_not_a_sql_file(&session, 1).await;
    // A file that is no SQL file.
    let notes_file = cwd.join("notes.txt");
    std::fs::write(&notes_file, "select 1").unwrap();
    session
        .nvim
        .exec_lua(
            "vim.cmd.edit(vim.fn.fnameescape(...)) vim.cmd('QuerymoonCancel')",
            vec![Value::from(notes_file.display().to_string())],
        )
        .await
        .unwrap();
    wait_for_not_a_sql_file(&session, 2).await;
    // Transaction commands, too.
    for (command, count) in [
        ("QuerymoonCommit", 3),
        ("QuerymoonRollback", 4),
        ("QuerymoonAutoCommit", 5),
    ] {
        lua(&session, &format!("vim.cmd('{command}')")).await;
        wait_for_not_a_sql_file(&session, count).await;
    }
    session.kill().await;
}

/// Opens a SQL file with four lines and replaces the querymoon client with a
/// stub that records the arguments of its last request in `_G.captured`.
async fn sql_file_with_stub_client(session: &Session, cwd: &Path) {
    let file = cwd.join("q.sql");
    std::fs::write(&file, "select 1;\nselect 2;\nselect 3;\nselect 4;\n").unwrap();
    session
        .nvim
        .exec_lua(
            r#"vim.cmd.edit(vim.fn.fnameescape(...))
               vim.bo.filetype = "sql"
               local client = {
                 offset_encoding = "utf-16",
                 request = function(_, _, params) _G.captured = params.arguments[1] end,
               }
               vim.lsp.get_clients = function() return { client } end"#,
            vec![Value::from(file.display().to_string())],
        )
        .await
        .unwrap();
}

/// Runs `command` and returns the run's mode and range lines (start, end).
async fn run_range(session: &Session, command: &str) -> (String, u64, u64) {
    let code = format!(
        "_G.captured = nil
         vim.cmd({command:?})
         local a = _G.captured
         return {{ a.mode, a.range.start.line, a.range.start.character,
                  a.range['end'].line, a.range['end'].character }}"
    );
    let got = lua(session, &code).await;
    let got = got.as_array().unwrap();
    assert_eq!(got[2].as_u64(), Some(0), "linewise start: {got:?}");
    assert_eq!(got[4].as_u64(), Some(0), "linewise end: {got:?}");
    (
        got[0].as_str().unwrap().to_owned(),
        got[1].as_u64().unwrap(),
        got[3].as_u64().unwrap(),
    )
}

#[tokio::test]
async fn run_with_a_range_runs_exactly_those_lines() {
    let sandbox = tempfile::tempdir().unwrap();
    let (mut session, cwd) = start(sandbox.path(), "vim.g.querymoon_welcome = false").await;
    sql_file_with_stub_client(&session, &cwd).await;

    // No visual selection in this buffer yet: the whole file, not line -1.
    let selection = lua(&session, "return vim.api.nvim_buf_get_mark(0, '<')[1]").await;
    assert_eq!(selection.as_u64(), Some(0), "no prior visual selection");
    assert_eq!(
        run_range(&session, "%QuerymoonRun").await,
        ("selection".to_owned(), 0, 4)
    );

    // Line 1 selected last; an explicit range still runs its own lines.
    lua(
        &session,
        "vim.cmd.normal({ 'ggV' .. vim.keycode('<Esc>'), bang = true })",
    )
    .await;
    let selection = lua(&session, "return vim.api.nvim_buf_get_mark(0, '<')[1]").await;
    assert_eq!(selection.as_u64(), Some(1), "line 1 was selected");
    assert_eq!(
        run_range(&session, "2,3QuerymoonRun").await,
        ("selection".to_owned(), 1, 3)
    );
    assert_eq!(
        run_range(&session, "%QuerymoonRun").await,
        ("selection".to_owned(), 0, 4)
    );
    // `:'<,'>` is the selection's lines.
    assert_eq!(
        run_range(&session, "'<,'>QuerymoonRun").await,
        ("selection".to_owned(), 0, 1)
    );

    // Without a range: the statement under the cursor, as before.
    let statement = lua(
        &session,
        "_G.captured = nil
         vim.api.nvim_win_set_cursor(0, { 3, 2 })
         vim.cmd('QuerymoonRun')
         local a = _G.captured
         return { a.mode, a.position.line, a.position.character, a.range == nil }",
    )
    .await;
    let statement = statement.as_array().unwrap();
    assert_eq!(statement[0].as_str(), Some("statement"));
    assert_eq!(statement[1].as_u64(), Some(2));
    assert_eq!(statement[2].as_u64(), Some(2));
    assert_eq!(statement[3].as_bool(), Some(true));
    session.kill().await;
}

#[tokio::test]
async fn run_with_the_selection_range_keeps_a_characterwise_selection() {
    let sandbox = tempfile::tempdir().unwrap();
    let (mut session, cwd) = start(sandbox.path(), "vim.g.querymoon_welcome = false").await;
    sql_file_with_stub_client(&session, &cwd).await;

    // "select" on line 2, characterwise.
    lua(
        &session,
        "vim.cmd.normal({ '2Gv5l' .. vim.keycode('<Esc>'), bang = true })",
    )
    .await;
    let range = lua(
        &session,
        "_G.captured = nil
         vim.cmd(\"'<,'>QuerymoonRun\")
         local r = _G.captured.range
         return { _G.captured.mode, r.start.line, r.start.character,
                  r['end'].line, r['end'].character }",
    )
    .await;
    let range: Vec<_> = range.as_array().unwrap().iter().collect();
    assert_eq!(range[0].as_str(), Some("selection"));
    assert_eq!(
        range[1..].iter().map(|v| v.as_u64()).collect::<Vec<_>>(),
        [Some(1), Some(0), Some(1), Some(6)],
        "exactly the selected characters"
    );

    // Another range still runs its own whole lines.
    assert_eq!(
        run_range(&session, "2,3QuerymoonRun").await,
        ("selection".to_owned(), 1, 3)
    );
    session.kill().await;
}

#[tokio::test]
async fn format_command_asks_with_the_buffers_indentation_and_applies_edits() {
    let sandbox = tempfile::tempdir().unwrap();
    let (mut session, cwd) = start(sandbox.path(), "vim.g.querymoon_welcome = false").await;
    let file = cwd.join("q.sql");
    std::fs::write(&file, "select a, b from t;\n").unwrap();
    // A stub client: records the request, answers with an edit when asked to.
    let got = session
        .nvim
        .exec_lua(
            r#"vim.cmd.edit(vim.fn.fnameescape(...))
               vim.bo.shiftwidth = 2
               vim.bo.expandtab = false
               local client = { offset_encoding = "utf-16" }
               function client:request(method, params, callback)
                 _G.request = { method = method, params = params }
                 _G.answer = callback
               end
               vim.lsp.get_client_by_id = function(id) return id == 7 and client or nil end
               local range = { start = { line = 0, character = 2 }, ["end"] = { line = 0, character = 2 } }
               local buf = vim.api.nvim_get_current_buf()
               require("querymoon").format_command({ arguments = { { range = range } } }, { bufnr = buf, client_id = 7 })
               local edit = { range = { start = { line = 0, character = 6 }, ["end"] = { line = 0, character = 7 } }, newText = "\n\t" }
               _G.answer(nil, { edit })
               local p = _G.request.params
               return {
                 _G.request.method, p.textDocument.uri == vim.uri_from_bufnr(buf),
                 p.range.start.character, p.options.tabSize, p.options.insertSpaces,
                 table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "|"),
               }"#,
            vec![Value::from(file.display().to_string())],
        )
        .await
        .unwrap();
    let got: Vec<_> = got.as_array().unwrap().iter().collect();
    assert_eq!(got[0].as_str(), Some("textDocument/rangeFormatting"));
    assert_eq!(got[1].as_bool(), Some(true));
    assert_eq!(got[2].as_u64(), Some(2));
    assert_eq!(got[3].as_u64(), Some(2), "tabSize from 'shiftwidth'");
    assert_eq!(
        got[4].as_bool(),
        Some(false),
        "insertSpaces from 'expandtab'"
    );
    assert_eq!(got[5].as_str(), Some("select|\ta, b from t;"));

    // Answers for an older text, errors and unknown clients change nothing.
    let got = lua(
        &session,
        r#"local buf = vim.api.nvim_get_current_buf()
           local range = { start = { line = 0, character = 0 }, ["end"] = { line = 0, character = 0 } }
           require("querymoon").format_command({ arguments = { { range = range } } }, { bufnr = buf, client_id = 7 })
           vim.api.nvim_buf_set_lines(buf, -1, -1, false, { "-- typed meanwhile" })
           local edit = { range = { start = { line = 0, character = 0 }, ["end"] = { line = 0, character = 0 } }, newText = "  " }
           _G.answer(nil, { edit })
           require("querymoon").format_command({ arguments = { { range = range } } }, { bufnr = buf, client_id = 7 })
           _G.answer({ message = "boom" }, nil)
           _G.request = nil
           require("querymoon").format_command({ arguments = { { range = range } } }, { bufnr = buf, client_id = 8 })
           return { table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "|"), _G.request == nil }"#,
    )
    .await;
    let got: Vec<_> = got.as_array().unwrap().iter().collect();
    assert_eq!(
        got[0].as_str(),
        Some("select|\ta, b from t;|-- typed meanwhile")
    );
    assert_eq!(got[1].as_bool(), Some(true));
    assert!(
        notes(&session)
            .await
            .iter()
            .any(|n| n.contains("formatting failed: boom")),
        "{:?}",
        notes(&session).await
    );
    session.kill().await;
}

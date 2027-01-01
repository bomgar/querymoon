//! Drives the language server through the LSP wire protocol, like Neovim does.

use querymoon_db::config::{ConnectionId, UnfilteredWrites};
use querymoon_db::split::Dialect;
use querymoon_lsp::execute::{
    BoxFuture, CheckUnavailable, Confirmed, Executor, Problem, ProgressSink, RunOutcome,
    RunRequest, Severity, TransactionAction, WriteCheck,
};
use querymoon_lsp::{Context, Documents};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

struct Client<R, W> {
    reader: BufReader<R>,
    writer: W,
    next_id: i64,
    /// Notifications that arrived while waiting for a response.
    skipped: std::collections::VecDeque<Value>,
    /// The answer to `querymoon/confirmRun`.
    confirm: Value,
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Client<R, W> {
    fn new(reader: R, writer: W) -> Self {
        Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 1,
            skipped: std::collections::VecDeque::new(),
            confirm: Value::Null,
        }
    }

    async fn send(&mut self, message: Value) {
        let body = message.to_string();
        let frame = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        self.writer.write_all(frame.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    async fn read(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut line = String::new();
            self.reader.read_line(&mut line).await.unwrap();
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = value.parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        self.reader.read_exact(&mut body).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// Sends a request and returns its result, skipping server notifications.
    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        loop {
            let message = self.next().await;
            if message.get("method").is_none() && message["id"] == id {
                assert!(message.get("error").is_none(), "{message}");
                return message["result"].clone();
            }
            if message.get("id").is_none() {
                self.skipped.push_back(message);
            }
        }
    }

    /// The next message from the server; requests from the server (e.g. creating
    /// progress) are answered with `null` and returned too.
    async fn next(&mut self) -> Value {
        let message = tokio::time::timeout(Duration::from_secs(5), self.read())
            .await
            .expect("message in time");
        if message.get("method").is_some() && message.get("id").is_some() {
            let id = message["id"].clone();
            let result = if message["method"] == "querymoon/confirmRun" {
                self.confirm.clone()
            } else {
                Value::Null
            };
            self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}))
                .await;
        }
        message
    }

    /// Waits for the next server message with `method`, skipping others.
    async fn expect(&mut self, method: &str) -> Value {
        if let Some(i) = self.skipped.iter().position(|m| m["method"] == method)
            && let Some(message) = self.skipped.remove(i)
        {
            return message["params"].clone();
        }
        loop {
            let message = self.next().await;
            if message["method"] == method {
                return message["params"].clone();
            }
        }
    }

    /// Waits for published diagnostics with exactly `count` entries.
    async fn diagnostics_with(&mut self, count: usize) -> Value {
        loop {
            let published = self.expect("textDocument/publishDiagnostics").await;
            if published["diagnostics"].as_array().map(Vec::len) == Some(count) {
                return published;
            }
        }
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await;
    }

    async fn initialize(&mut self) -> Value {
        self.initialize_with(json!({})).await
    }

    async fn initialize_with(&mut self, capabilities: Value) -> Value {
        let result = self
            .request(
                "initialize",
                json!({"processId": null, "capabilities": capabilities}),
            )
            .await;
        self.notify("initialized", json!({})).await;
        result
    }
}

fn uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

/// Records runs; finishes them with `outcome`, or waits for a cancel when `block`.
#[derive(Default)]
struct FakeExecutor {
    runs: Mutex<Vec<RunRequest>>,
    outcome: Mutex<Option<RunOutcome>>,
    block: std::sync::atomic::AtomicBool,
    cancelled: Mutex<Vec<String>>,
    cancel: tokio::sync::Notify,
    /// Every statement handed to `check`.
    checked: Mutex<Vec<String>>,
    /// Checks fail as if the database were unreachable; the notice comes once.
    unreachable: std::sync::atomic::AtomicBool,
    notified: std::sync::atomic::AtomicBool,
    /// Tables revealed in the tree: (connection, schema, relation).
    revealed: Mutex<Vec<(String, String, String)>>,
    /// The next check computes its results, then waits for `release`.
    hold_next_check: std::sync::atomic::AtomicBool,
    holding: std::sync::atomic::AtomicBool,
    release: tokio::sync::Notify,
    /// Checks that have returned.
    finished_checks: std::sync::atomic::AtomicUsize,
    /// `missing` exists (as if created by a run).
    created: std::sync::atomic::AtomicBool,
    /// Transaction actions: (connection, action).
    transactions: Mutex<Vec<(String, TransactionAction)>>,
    /// Edits applied or aborted: (what, id).
    edits: Mutex<Vec<(&'static str, u64)>>,
    /// The connection's setting for writes without `WHERE`.
    unfiltered: Mutex<UnfilteredWrites>,
}

fn test_catalog() -> querymoon_db::driver::catalog::Catalog {
    use querymoon_db::driver::RelationKind;
    use querymoon_db::driver::catalog::{Catalog, ColumnInfo, RelationInfo, SchemaCatalog};
    let column = |name: &str, data_type: &str| ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
        nullable: true,
        primary_key: false,
        default: None,
        comment: None,
    };
    Catalog {
        schemas: vec![SchemaCatalog {
            name: "shop".into(),
            relations: vec![RelationInfo {
                name: "users".into(),
                kind: RelationKind::Table,
                comment: None,
                columns: vec![column("id", "bigint"), column("name", "text")],
            }],
        }],
        functions: Vec::new(),
        search_path: vec!["shop".into()],
    }
}

impl Executor for FakeExecutor {
    fn write_check(&self, connection: &ConnectionId) -> Result<WriteCheck, String> {
        Ok(WriteCheck {
            setting: *self.unfiltered.lock().unwrap(),
            label: format!("My {connection}"),
            target: 7,
        })
    }

    fn dialect(&self, connection: &ConnectionId) -> Result<Dialect, String> {
        if connection.as_str() == "broken" {
            Err("connection broken has an invalid config".into())
        } else {
            Ok(Dialect::Postgres)
        }
    }

    fn run(&self, request: RunRequest, progress: ProgressSink) -> BoxFuture<'_, RunOutcome> {
        Box::pin(async move {
            for index in 0..request.statements.len() {
                let _ = progress.send(index);
            }
            self.runs.lock().unwrap().push(request);
            if self.block.load(std::sync::atomic::Ordering::SeqCst) {
                self.cancel.notified().await;
                return RunOutcome::Cancelled;
            }
            self.outcome
                .lock()
                .unwrap()
                .clone()
                .unwrap_or(RunOutcome::Completed)
        })
    }

    fn cancel(&self, connection: &ConnectionId) -> BoxFuture<'_, ()> {
        self.cancelled
            .lock()
            .unwrap()
            .push(connection.as_str().to_owned());
        self.cancel.notify_one();
        Box::pin(async {})
    }

    /// Rollback fails; the rest succeed.
    fn transaction(
        &self,
        connection: &ConnectionId,
        action: TransactionAction,
    ) -> BoxFuture<'_, Result<String, String>> {
        self.transactions
            .lock()
            .unwrap()
            .push((connection.as_str().to_owned(), action));
        Box::pin(async move {
            match action {
                TransactionAction::Rollback => Err("rollback failed".to_owned()),
                other => Ok(format!("{other:?} done")),
            }
        })
    }

    /// Edits 1 apply; others are not waiting.
    fn apply_edits(&self, id: u64) -> BoxFuture<'_, Result<String, String>> {
        self.edits.lock().unwrap().push(("apply", id));
        Box::pin(async move {
            if id == 1 {
                Ok("saved 1 row".to_owned())
            } else {
                Err("not waiting".to_owned())
            }
        })
    }

    fn abort_edits(&self, id: u64) -> BoxFuture<'_, Result<String, String>> {
        self.edits.lock().unwrap().push(("abort", id));
        Box::pin(async { Ok("not applied".to_owned()) })
    }

    fn catalog(
        &self,
        connection: &ConnectionId,
    ) -> BoxFuture<'_, Result<Arc<querymoon_db::driver::catalog::Catalog>, String>> {
        let offline = connection.as_str() == "offline";
        Box::pin(async move {
            if offline {
                Err("cannot connect".to_owned())
            } else {
                Ok(Arc::new(test_catalog()))
            }
        })
    }

    fn reveal(&self, connection: &ConnectionId, schema: &str, relation: &str) {
        self.revealed.lock().unwrap().push((
            connection.as_str().to_owned(),
            schema.to_owned(),
            relation.to_owned(),
        ));
    }

    /// `frm` is a syntax error at its position, `missing` an unknown table.
    fn check(
        &self,
        _: &ConnectionId,
        statements: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<Option<Problem>>, CheckUnavailable>> {
        Box::pin(async move {
            use std::sync::atomic::Ordering;
            if self.unreachable.load(Ordering::SeqCst) {
                let first = !self.notified.swap(true, Ordering::SeqCst);
                return Err(CheckUnavailable {
                    notice: first.then(|| "cannot connect".to_owned()),
                });
            }
            self.checked
                .lock()
                .unwrap()
                .extend(statements.iter().cloned());
            let created = self.created.load(Ordering::SeqCst);
            let results = statements
                .iter()
                .map(|sql| {
                    if let Some(at) = sql.find("frm") {
                        Some(Problem {
                            message: "syntax error at or near \"frm\"".into(),
                            position: Some(at),
                            severity: Severity::Error,
                        })
                    } else if sql.contains("missing") && !created {
                        Some(Problem {
                            message: "relation \"missing\" does not exist".into(),
                            position: None,
                            severity: Severity::Warning,
                        })
                    } else {
                        None
                    }
                })
                .collect();
            if self.hold_next_check.swap(false, Ordering::SeqCst) {
                self.holding.store(true, Ordering::SeqCst);
                self.release.notified().await;
            }
            self.finished_checks.fetch_add(1, Ordering::SeqCst);
            Ok(results)
        })
    }
}

fn context(documents: &Documents) -> Context {
    context_with(documents, Arc::new(FakeExecutor::default()))
}

/// Live checks effectively off (tests about other things see no check results).
fn context_with(documents: &Documents, executor: Arc<FakeExecutor>) -> Context {
    checking_context(documents, executor, Duration::from_secs(3600))
}

fn checking_context(
    documents: &Documents,
    executor: Arc<FakeExecutor>,
    delay: Duration,
) -> Context {
    Context {
        documents: documents.clone(),
        executor,
        check_delay: delay,
        analysis: Arc::new(querymoon_lsp::analysis::tolerant::Tolerant),
    }
}

fn in_memory(documents: &Documents) -> Client<impl AsyncRead + Unpin, impl AsyncWrite + Unpin> {
    connect(context(documents))
}

fn connect(context: Context) -> Client<impl AsyncRead + Unpin, impl AsyncWrite + Unpin> {
    let (client_end, server_end) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(server_end);
    tokio::spawn(
        async move { querymoon_lsp::server::serve(server_read, server_write, context).await },
    );
    let (read, write) = tokio::io::split(client_end);
    Client::new(read, write)
}

/// Waits until `check` holds (notifications are processed asynchronously).
async fn eventually(check: impl Fn() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not reached");
}

#[tokio::test]
async fn initialize_reports_capabilities() {
    let docs = Documents::new(Path::new("/w"));
    let mut client = in_memory(&docs);
    let result = client.initialize().await;
    assert_eq!(result["serverInfo"]["name"], "querymoon");
    // Full sync, open/close, and no save notifications (not handled).
    assert_eq!(
        result["capabilities"]["textDocumentSync"],
        serde_json::json!({ "openClose": true, "change": 1 })
    );
    assert_eq!(result["capabilities"]["positionEncoding"], "utf-16");
    assert_eq!(result["capabilities"]["codeActionProvider"], true);
    assert_eq!(
        result["capabilities"]["completionProvider"]["triggerCharacters"],
        json!(["."])
    );
    assert_eq!(result["capabilities"]["hoverProvider"], true);
    assert_eq!(result["capabilities"]["definitionProvider"], true);
    assert_eq!(result["capabilities"]["documentFormattingProvider"], true);
    assert_eq!(
        result["capabilities"]["documentRangeFormattingProvider"],
        true
    );
    // The format command is the client's (it knows the indentation settings).
    assert_eq!(
        result["capabilities"]["executeCommandProvider"]["commands"],
        json!([
            "querymoon.run",
            "querymoon.explain",
            "querymoon.explainAnalyze",
            "querymoon.cancel",
            "querymoon.commit",
            "querymoon.rollback",
            "querymoon.toggleAutoCommit",
            "querymoon.applyEdits",
            "querymoon.abortEdits"
        ])
    );
    assert_eq!(client.request("shutdown", Value::Null).await, Value::Null);
}

#[tokio::test]
async fn tracks_documents_and_their_connection() {
    let dir = tempfile::tempdir().unwrap();
    let wd = dir.path();
    let file = wd.join("connections/local/sql/q.sql");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let docs = Documents::new(wd);
    let mut client = in_memory(&docs);
    client.initialize().await;

    let uri = uri(&file);
    client
        .notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": "sql", "version": 1, "text": "select 1"}}),
        )
        .await;
    let info = client
        .request("querymoon/bufferInfo", json!({"uri": uri}))
        .await;
    assert_eq!(info, json!({"connectionId": "local"}));
    assert_eq!(docs.get(&uri).unwrap().text, "select 1");

    client
        .notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": "select 2"}]}),
        )
        .await;
    eventually(|| docs.get(&uri).is_some_and(|d| d.version == 2)).await;
    assert_eq!(docs.get(&uri).unwrap().text, "select 2");

    client
        .notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri}}),
        )
        .await;
    eventually(|| docs.is_empty()).await;
}

#[tokio::test]
async fn buffer_info_for_unopened_and_unbound_files() {
    let docs = Documents::new(Path::new("/w"));
    let mut client = in_memory(&docs);
    client.initialize().await;
    let bound = client
        .request(
            "querymoon/bufferInfo",
            json!({"uri": "file:///w/connections/pg/sql/x.sql"}),
        )
        .await;
    assert_eq!(bound, json!({"connectionId": "pg"}));
    let unbound = client
        .request("querymoon/bufferInfo", json!({"uri": "file:///tmp/x.sql"}))
        .await;
    assert_eq!(unbound, json!({"connectionId": null}));
}

#[tokio::test]
async fn serves_clients_on_a_unix_socket() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lsp.sock");
    std::fs::write(&path, "stale").unwrap();
    let docs = Documents::new(dir.path());
    let socket = querymoon_lsp::socket::LspSocket::bind(&path, context(&docs)).unwrap();
    assert_eq!(socket.path(), path);

    for _ in 0..2 {
        let stream = tokio::net::UnixStream::connect(&path).await.unwrap();
        let (read, write) = tokio::io::split(stream);
        let mut client = Client::new(read, write);
        assert_eq!(client.initialize().await["serverInfo"]["name"], "querymoon");
    }
    drop(socket);
    assert!(!path.exists());
}

const CAPABILITIES: &str = r#"{"general": {"positionEncodings": ["utf-8", "utf-16"]}, "window": {"workDoneProgress": true}}"#;

/// A working directory with one SQL file bound to `connection`, opened in a client.
struct Fixture<C> {
    _dir: tempfile::TempDir,
    uri: String,
    executor: Arc<FakeExecutor>,
    client: C,
}

async fn fixture(
    connection: &str,
    text: &str,
) -> Fixture<Client<impl AsyncRead + Unpin, impl AsyncWrite + Unpin>> {
    fixture_with(
        connection,
        text,
        Duration::from_secs(3600),
        FakeExecutor::default(),
    )
    .await
}

async fn fixture_with(
    connection: &str,
    text: &str,
    check_delay: Duration,
    executor: FakeExecutor,
) -> Fixture<Client<impl AsyncRead + Unpin, impl AsyncWrite + Unpin>> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir
        .path()
        .join(format!("connections/{connection}/sql/q.sql"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let docs = Documents::new(dir.path());
    let executor = Arc::new(executor);
    let mut client = connect(checking_context(&docs, Arc::clone(&executor), check_delay));
    let result = client
        .initialize_with(serde_json::from_str(CAPABILITIES).unwrap())
        .await;
    assert_eq!(result["capabilities"]["positionEncoding"], "utf-8");
    let uri = uri(&file);
    client
        .notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": "sql", "version": 1, "text": text}}),
        )
        .await;
    eventually(|| docs.get(&uri).is_some()).await;
    Fixture {
        _dir: dir,
        uri,
        executor,
        client,
    }
}

fn run_args(uri: &str, mode: &str, extra: Value) -> Value {
    let mut args = json!({"uri": uri, "mode": mode});
    if let (Some(args), Value::Object(extra)) = (args.as_object_mut(), extra) {
        args.extend(extra);
    }
    json!({"command": "querymoon.run", "arguments": [args]})
}

const SQL: &str = "select 'ä';\nselect * frm t;\n";

#[tokio::test]
async fn runs_the_statement_at_the_cursor_with_progress() {
    let mut f = fixture("pg", SQL).await;
    let result = f
        .client
        .request(
            "workspace/executeCommand",
            run_args(
                &f.uri,
                "statement",
                json!({"position": {"line": 0, "character": 3}}),
            ),
        )
        .await;
    assert_eq!(result, Value::Null);
    // Earlier diagnostics are cleared when a run starts.
    let cleared = f.client.expect("textDocument/publishDiagnostics").await;
    assert_eq!(cleared["diagnostics"], json!([]));
    let begin = f.client.expect("$/progress").await;
    assert_eq!(begin["value"]["kind"], "begin");
    assert_eq!(begin["value"]["title"], "Running SQL");
    loop {
        let progress = f.client.expect("$/progress").await;
        if progress["value"]["kind"] == "end" {
            assert_eq!(progress["value"]["message"], "done");
            break;
        }
    }
    let runs = f.executor.runs.lock().unwrap().clone();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].statements, ["select 'ä'"]);
    assert_eq!(runs[0].connection.as_str(), "pg");
    assert!(
        runs[0]
            .path
            .as_ref()
            .unwrap()
            .ends_with("connections/pg/sql/q.sql")
    );
    assert_eq!(runs[0].uri, f.uri);
}

#[tokio::test]
async fn failures_become_diagnostics() {
    let mut f = fixture("pg", SQL).await;
    *f.executor.outcome.lock().unwrap() = Some(RunOutcome::Failed {
        index: 1,
        message: "syntax error at or near \"frm\"".into(),
        position: Some(9),
    });
    f.client
        .request(
            "workspace/executeCommand",
            run_args(&f.uri, "buffer", json!({})),
        )
        .await;
    assert_eq!(
        f.client.expect("textDocument/publishDiagnostics").await["diagnostics"],
        json!([])
    );
    let published = f.client.expect("textDocument/publishDiagnostics").await;
    assert_eq!(published["uri"], f.uri);
    assert_eq!(published["version"], 1);
    let diagnostic = &published["diagnostics"][0];
    assert_eq!(
        diagnostic["range"],
        json!({"start": {"line": 1, "character": 9}, "end": {"line": 1, "character": 12}})
    );
    assert_eq!(diagnostic["severity"], 1);
    assert_eq!(diagnostic["source"], "querymoon");
    assert_eq!(diagnostic["message"], "syntax error at or near \"frm\"");
    assert_eq!(
        f.executor.runs.lock().unwrap()[0].statements,
        ["select 'ä'", "select * frm t"]
    );
}

/// The statements' states in a `querymoon/runState` notification.
fn states(params: &Value) -> Vec<String> {
    params["statements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["state"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn reports_the_state_of_each_statement() {
    let mut f = fixture("pg", SQL).await;
    *f.executor.outcome.lock().unwrap() = Some(RunOutcome::Failed {
        index: 0,
        message: "boom".into(),
        position: None,
    });
    f.client
        .request(
            "workspace/executeCommand",
            run_args(&f.uri, "buffer", json!({})),
        )
        .await;
    let first = f.client.expect("querymoon/runState").await;
    assert_eq!(first["uri"], f.uri);
    assert_eq!(states(&first), ["running", "queued"]);
    // UTF-8 positions (negotiated): 'ä' takes two bytes.
    assert_eq!(
        first["statements"][0]["range"],
        json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 11}})
    );
    assert_eq!(
        first["statements"][1]["range"]["start"],
        json!({"line": 1, "character": 0})
    );
    let mut last = first.clone();
    while states(&last) != ["failed", "skipped"] {
        last = f.client.expect("querymoon/runState").await;
        assert_eq!(last["run"], first["run"]);
    }

    // A rejected run that never started is not reported; the next run is a new one.
    *f.executor.outcome.lock().unwrap() = None;
    f.client
        .request(
            "workspace/executeCommand",
            run_args(
                &f.uri,
                "statement",
                json!({"position": {"line": 1, "character": 0}}),
            ),
        )
        .await;
    let mut next = f.client.expect("querymoon/runState").await;
    assert!(next["run"].as_u64() > first["run"].as_u64());
    while states(&next) != ["ok"] {
        next = f.client.expect("querymoon/runState").await;
    }
    assert_eq!(next["statements"].as_array().unwrap().len(), 1);
}

const UNFILTERED: &str = "select 1;\ndelete from t\nwhere id = 1;\nupdate t set a = 1;";

#[tokio::test]
async fn asks_before_writes_without_where() {
    let mut f = fixture("pg", UNFILTERED).await;
    let whole = run_args(&f.uri, "buffer", json!({}));

    // Cancelled: nothing runs, not even the statement before it.
    f.client.confirm = json!({"run": false, "remember": true});
    f.client
        .request("workspace/executeCommand", whole.clone())
        .await;
    let asked = f.client.expect("querymoon/confirmRun").await;
    assert_eq!(
        asked,
        json!({"connection": "My pg", "statements": [{"line": 4, "sql": "update t set a = 1"}]})
    );
    // No usable answer: nothing runs either, and the user is told.
    f.client.confirm = Value::Null;
    f.client
        .request("workspace/executeCommand", whole.clone())
        .await;
    let message = f.client.expect("window/showMessage").await;
    assert!(
        message["message"].as_str().unwrap().starts_with("Not run"),
        "{message}"
    );
    assert!(f.executor.runs.lock().unwrap().is_empty());

    f.client.confirm = json!({"run": true, "remember": true});
    f.client.request("workspace/executeCommand", whole).await;
    f.client.expect("querymoon/runState").await;
    let run = f.executor.runs.lock().unwrap()[0].clone();
    assert_eq!(run.statements.len(), 3);
    assert_eq!(
        run.confirmed,
        Some(Confirmed {
            target: 7,
            remember: true
        })
    );
}

#[tokio::test]
async fn a_selection_without_its_where_asks_and_filtered_writes_do_not() {
    let mut f = fixture("pg", UNFILTERED).await;
    f.client.confirm = json!({"run": true, "remember": false});
    let range = |end: u32| json!({"range": {"start": {"line": 1, "character": 0}, "end": {"line": end, "character": 0}}});
    // With the WHERE line nothing is asked.
    f.client
        .request(
            "workspace/executeCommand",
            run_args(&f.uri, "selection", range(3)),
        )
        .await;
    f.client.expect("querymoon/runState").await;
    assert_eq!(f.executor.runs.lock().unwrap()[0].confirmed, None);
    f.client
        .request(
            "workspace/executeCommand",
            run_args(&f.uri, "selection", range(2)),
        )
        .await;
    let asked = f.client.expect("querymoon/confirmRun").await;
    assert_eq!(
        asked["statements"],
        json!([{"line": 2, "sql": "delete from t"}])
    );
}

#[tokio::test]
async fn a_connection_can_allow_or_refuse_writes_without_where() {
    let mut f = fixture("pg", UNFILTERED).await;
    let whole = run_args(&f.uri, "buffer", json!({}));
    *f.executor.unfiltered.lock().unwrap() = UnfilteredWrites::Refuse;
    f.client
        .request("workspace/executeCommand", whole.clone())
        .await;
    let message = f.client.expect("window/showMessage").await;
    assert_eq!(
        message["message"],
        "My pg refuses UPDATE/DELETE without WHERE (line 4)"
    );
    assert!(f.executor.runs.lock().unwrap().is_empty());

    // Allowed: not asked (an unanswered prompt would not run).
    *f.executor.unfiltered.lock().unwrap() = UnfilteredWrites::Allow;
    f.client.request("workspace/executeCommand", whole).await;
    f.client.expect("querymoon/runState").await;
    assert_eq!(f.executor.runs.lock().unwrap()[0].confirmed, None);
}

#[tokio::test]
async fn runs_a_selection_in_utf8_positions() {
    let mut f = fixture("pg", SQL).await;
    // Line 1 from "select" to the end, in UTF-8 bytes.
    f.client
        .request(
            "workspace/executeCommand",
            run_args(
                &f.uri,
                "selection",
                json!({"range": {"start": {"line": 1, "character": 0}, "end": {"line": 2, "character": 0}}}),
            ),
        )
        .await;
    f.client.expect("textDocument/publishDiagnostics").await;
    // The run starts once the client answered the progress request.
    f.client.expect("$/progress").await;
    eventually(|| !f.executor.runs.lock().unwrap().is_empty()).await;
    assert_eq!(
        f.executor.runs.lock().unwrap()[0].statements,
        ["select * frm t"]
    );
}

#[tokio::test]
async fn explains_why_nothing_runs() {
    // No statement at the cursor.
    let mut f = fixture("pg", SQL).await;
    f.client
        .request(
            "workspace/executeCommand",
            run_args(
                &f.uri,
                "statement",
                json!({"position": {"line": 2, "character": 0}}),
            ),
        )
        .await;
    let message = f.client.expect("window/showMessage").await;
    assert_eq!(message["type"], 2);
    assert_eq!(message["message"], "No SQL statement at the cursor");

    // Rejected by the executor.
    *f.executor.outcome.lock().unwrap() =
        Some(RunOutcome::Rejected("a query is already running".into()));
    f.client
        .request(
            "workspace/executeCommand",
            run_args(&f.uri, "buffer", json!({})),
        )
        .await;
    let message = f.client.expect("window/showMessage").await;
    assert_eq!(message["type"], 1);
    assert_eq!(message["message"], "a query is already running");

    // Unknown document.
    f.client
        .request(
            "workspace/executeCommand",
            run_args("file:///nowhere.sql", "buffer", json!({})),
        )
        .await;
    let message = f.client.expect("window/showMessage").await;
    assert_eq!(message["message"], "The document is not open");

    // Invalid connection config.
    let mut broken = fixture("broken", SQL).await;
    broken
        .client
        .request(
            "workspace/executeCommand",
            run_args(&broken.uri, "buffer", json!({})),
        )
        .await;
    let message = broken.client.expect("window/showMessage").await;
    assert!(
        message["message"]
            .as_str()
            .unwrap()
            .contains("invalid config"),
        "{message}"
    );
}

#[tokio::test]
async fn unbound_files_cannot_run() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("loose.sql");
    let docs = Documents::new(dir.path());
    let mut client = in_memory(&docs);
    client.initialize().await;
    let uri = uri(&file);
    client
        .notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": "sql", "version": 1, "text": "select 1"}}),
        )
        .await;
    eventually(|| docs.get(&uri).is_some()).await;
    client
        .request(
            "workspace/executeCommand",
            run_args(&uri, "buffer", json!({})),
        )
        .await;
    let message = client.expect("window/showMessage").await;
    assert!(
        message["message"]
            .as_str()
            .unwrap()
            .contains("belongs to no connection"),
        "{message}"
    );
    // No run code actions either; formatting works without a connection.
    let actions = client
        .request(
            "textDocument/codeAction",
            json!({"textDocument": {"uri": uri}, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "context": {"diagnostics": []}}),
        )
        .await;
    assert_eq!(actions.as_array().unwrap().len(), 1, "{actions}");
    assert_eq!(actions[0]["title"], "Format statement");
    client
        .request(
            "workspace/executeCommand",
            json!({"command": "querymoon.cancel", "arguments": [{"uri": uri}]}),
        )
        .await;
    let message = client.expect("window/showMessage").await;
    assert!(
        message["message"]
            .as_str()
            .unwrap()
            .contains("belongs to no connection")
    );
    client
        .request(
            "workspace/executeCommand",
            json!({"command": "querymoon.commit", "arguments": [{"uri": uri}]}),
        )
        .await;
    let message = client.expect("window/showMessage").await;
    assert!(
        message["message"]
            .as_str()
            .unwrap()
            .contains("belongs to no connection")
    );
}

#[tokio::test]
async fn cancels_a_running_query() {
    let mut f = fixture("pg", SQL).await;
    f.executor
        .block
        .store(true, std::sync::atomic::Ordering::SeqCst);
    f.client
        .request(
            "workspace/executeCommand",
            run_args(&f.uri, "buffer", json!({})),
        )
        .await;
    f.client.expect("$/progress").await;
    eventually(|| !f.executor.runs.lock().unwrap().is_empty()).await;
    f.client
        .request(
            "workspace/executeCommand",
            json!({"command": "querymoon.cancel", "arguments": [{"uri": f.uri}]}),
        )
        .await;
    assert_eq!(*f.executor.cancelled.lock().unwrap(), ["pg"]);
    loop {
        let progress = f.client.expect("$/progress").await;
        if progress["value"]["kind"] == "end" {
            assert_eq!(progress["value"]["message"], "cancelled");
            break;
        }
    }
}

#[tokio::test]
async fn transaction_commands_act_on_the_connection_and_report() {
    let mut f = fixture("pg", SQL).await;
    for (command, kind, text) in [
        ("querymoon.commit", 3, "Commit done"),
        ("querymoon.toggleAutoCommit", 3, "ToggleAutoCommit done"),
        ("querymoon.rollback", 1, "rollback failed"),
    ] {
        f.client
            .request(
                "workspace/executeCommand",
                json!({"command": command, "arguments": [{"uri": f.uri}]}),
            )
            .await;
        let message = f.client.expect("window/showMessage").await;
        assert_eq!(message["type"], kind, "{message}");
        assert_eq!(message["message"], text);
    }
    assert_eq!(
        *f.executor.transactions.lock().unwrap(),
        [
            ("pg".to_owned(), TransactionAction::Commit),
            ("pg".to_owned(), TransactionAction::ToggleAutoCommit),
            ("pg".to_owned(), TransactionAction::Rollback),
        ]
    );
    // Unknown commands are refused.
    let id = 999;
    f.client
        .send(json!({"jsonrpc": "2.0", "id": id, "method": "workspace/executeCommand", "params": {"command": "querymoon.nope", "arguments": [{"uri": f.uri}]}}))
        .await;
    loop {
        let message = f.client.next().await;
        if message["id"] == id {
            assert!(message.get("error").is_some(), "{message}");
            break;
        }
    }
}

#[tokio::test]
async fn edit_commands_apply_or_abort_and_answer() {
    let mut f = fixture("pg", SQL).await;
    for (command, id, kind, ok, text) in [
        ("querymoon.applyEdits", 1, 3, true, "saved 1 row"),
        ("querymoon.applyEdits", 2, 1, false, "not waiting"),
        ("querymoon.abortEdits", 3, 3, true, "not applied"),
    ] {
        let answer = f
            .client
            .request(
                "workspace/executeCommand",
                json!({"command": command, "arguments": [{"id": id}]}),
            )
            .await;
        assert_eq!(answer, json!({"ok": ok, "message": text}));
        let message = f.client.expect("window/showMessage").await;
        assert_eq!(message["type"], kind, "{message}");
        assert_eq!(message["message"], text);
    }
    assert_eq!(
        *f.executor.edits.lock().unwrap(),
        [("apply", 1), ("apply", 2), ("abort", 3)]
    );
}

#[tokio::test]
async fn offers_run_code_actions() {
    let mut f = fixture("pg", SQL).await;
    let at_cursor = f
        .client
        .request(
            "textDocument/codeAction",
            json!({"textDocument": {"uri": f.uri}, "range": {"start": {"line": 0, "character": 2}, "end": {"line": 0, "character": 2}}, "context": {"diagnostics": []}}),
        )
        .await;
    let titles: Vec<&str> = at_cursor
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Run statement",
            "Run file",
            "Explain (estimated plan)",
            "Analyze (executes read-only query)",
            "Format statement"
        ]
    );
    let command = &at_cursor[0]["command"];
    assert_eq!(command["command"], "querymoon.run");
    assert_eq!(
        command["arguments"][0],
        json!({"uri": f.uri, "mode": "statement", "position": {"line": 0, "character": 2}})
    );
    let selected = f
        .client
        .request(
            "textDocument/codeAction",
            json!({"textDocument": {"uri": f.uri}, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 1, "character": 4}}, "context": {"diagnostics": []}}),
        )
        .await;
    assert_eq!(selected[0]["title"], "Run selection");
    assert_eq!(selected[0]["command"]["arguments"][0]["mode"], "selection");
    assert_eq!(
        selected[1]["command"]["arguments"][0],
        json!({"uri": f.uri, "mode": "buffer"})
    );
    // Formatting runs on the client, with the request's range.
    assert_eq!(selected[2]["title"], "Format selection");
    assert_eq!(
        selected[2]["command"],
        json!({
            "title": "Format selection",
            "command": "querymoon.format",
            "arguments": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 1, "character": 4}}}]
        })
    );
    // Between statements there is nothing to format.
    f.client
        .notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": f.uri, "version": 2}, "contentChanges": [{"text": "select 1;\n\n\nselect 2;"}]}),
        )
        .await;
    let between = f
        .client
        .request(
            "textDocument/codeAction",
            json!({"textDocument": {"uri": f.uri}, "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 0}}, "context": {"diagnostics": []}}),
        )
        .await;
    let titles: Vec<&str> = between
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Run statement", "Run file"]);
}

#[tokio::test]
async fn formats_documents_and_ranges_with_whitespace_edits() {
    let mut f = fixture("pg", "select 'ä',b from t;\nselect  1").await;
    let options = json!({"tabSize": 2, "insertSpaces": true});
    let edits = f
        .client
        .request(
            "textDocument/formatting",
            json!({"textDocument": {"uri": f.uri}, "options": options}),
        )
        .await;
    // UTF-8 positions (negotiated): `ä` counts two.
    assert_eq!(
        edits,
        json!([
            {"range": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 7}}, "newText": "\n  "},
            {"range": {"start": {"line": 0, "character": 12}, "end": {"line": 0, "character": 12}}, "newText": "\n  "},
            {"range": {"start": {"line": 0, "character": 13}, "end": {"line": 0, "character": 14}}, "newText": "\n"},
            {"range": {"start": {"line": 1, "character": 6}, "end": {"line": 1, "character": 8}}, "newText": " "},
        ])
    );
    // A range formats only the statements it touches.
    let edits = f
        .client
        .request(
            "textDocument/rangeFormatting",
            json!({"textDocument": {"uri": f.uri}, "options": options, "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 3}}}),
        )
        .await;
    assert_eq!(
        edits,
        json!([{"range": {"start": {"line": 1, "character": 6}, "end": {"line": 1, "character": 8}}, "newText": " "}])
    );
    // Unknown documents: nothing.
    let none = f
        .client
        .request(
            "textDocument/formatting",
            json!({"textDocument": {"uri": "file:///nope.sql"}, "options": options}),
        )
        .await;
    assert_eq!(none, Value::Null);
}

#[tokio::test]
async fn formats_unbound_files_in_utf16_with_tabs() {
    let (mut client, uri, _dir) = fixture_unbound().await;
    client
        .notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": "select '😀', b from t"}]}),
        )
        .await;
    let edits = client
        .request(
            "textDocument/formatting",
            json!({"textDocument": {"uri": uri}, "options": {"tabSize": 8, "insertSpaces": false}}),
        )
        .await;
    // UTF-16: the emoji counts two.
    assert_eq!(
        edits,
        json!([
            {"range": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 7}}, "newText": "\n\t"},
            {"range": {"start": {"line": 0, "character": 12}, "end": {"line": 0, "character": 13}}, "newText": "\n\t"},
            {"range": {"start": {"line": 0, "character": 14}, "end": {"line": 0, "character": 15}}, "newText": "\n"},
        ])
    );
}

#[tokio::test]
async fn rejects_unknown_commands_and_bad_arguments() {
    let mut f = fixture("pg", SQL).await;
    for params in [
        json!({"command": "querymoon.nope", "arguments": []}),
        json!({"command": "querymoon.run", "arguments": []}),
        json!({"command": "querymoon.run", "arguments": [{"mode": "buffer"}]}),
    ] {
        let id = 900;
        f.client
            .send(json!({"jsonrpc": "2.0", "id": id, "method": "workspace/executeCommand", "params": params}))
            .await;
        loop {
            let message = f.client.next().await;
            if message["id"] == id && message.get("method").is_none() {
                assert_eq!(message["error"]["code"], -32602, "{message}");
                break;
            }
        }
    }
}

const CHECKED_SQL: &str = "select 1;\nselect * frm t;\nselect x from missing;\n";

#[tokio::test]
async fn checks_statements_while_typing() {
    let mut f = fixture_with(
        "pg",
        CHECKED_SQL,
        Duration::from_millis(20),
        FakeExecutor::default(),
    )
    .await;
    let published = f.client.diagnostics_with(2).await;
    let diagnostics = published["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics[0]["severity"], 1);
    assert_eq!(
        diagnostics[0]["range"],
        json!({"start": {"line": 1, "character": 9}, "end": {"line": 1, "character": 12}})
    );
    assert_eq!(diagnostics[1]["severity"], 2);
    assert_eq!(
        diagnostics[1]["message"],
        "relation \"missing\" does not exist"
    );
    assert_eq!(published["version"], 1);

    // Fixing the typo re-checks only the changed statement.
    let fixed = CHECKED_SQL.replace("frm", "from");
    f.client
        .notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": f.uri, "version": 2}, "contentChanges": [{"text": fixed}]}),
        )
        .await;
    let published = f.client.diagnostics_with(1).await;
    assert_eq!(published["diagnostics"][0]["severity"], 2);
    assert_eq!(published["version"], 2);
    let checked = f.executor.checked.lock().unwrap().clone();
    assert_eq!(
        checked,
        [
            "select 1",
            "select * frm t",
            "select x from missing",
            "select * from t"
        ]
    );
}

#[tokio::test]
async fn reports_an_unreachable_database_once() {
    let executor = FakeExecutor::default();
    executor
        .unreachable
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut f = fixture_with("pg", "select 1", Duration::from_millis(10), executor).await;
    let message = f.client.expect("window/showMessage").await;
    assert_eq!(message["message"], "cannot connect");
    assert_eq!(message["type"], 2);
    for version in 2..4 {
        f.client
            .notify(
                "textDocument/didChange",
                json!({"textDocument": {"uri": f.uri, "version": version}, "contentChanges": [{"text": format!("select {version}")}]}),
            )
            .await;
        // No diagnostics from the failed check, and no second message.
        let published = f.client.expect("textDocument/publishDiagnostics").await;
        assert_eq!(published["diagnostics"], json!([]));
    }
    assert!(
        f.client
            .skipped
            .iter()
            .all(|m| m["method"] != "window/showMessage")
    );
}

#[tokio::test]
async fn run_failures_stay_until_their_statement_changes() {
    let mut f = fixture_with(
        "pg",
        "select 1;\nselect boom;\n",
        Duration::from_millis(10),
        FakeExecutor::default(),
    )
    .await;
    f.client.diagnostics_with(0).await;
    *f.executor.outcome.lock().unwrap() = Some(RunOutcome::Failed {
        index: 1,
        message: "column \"boom\" does not exist".into(),
        position: Some(7),
    });
    f.client
        .request(
            "workspace/executeCommand",
            run_args(&f.uri, "buffer", json!({})),
        )
        .await;
    let published = f.client.diagnostics_with(1).await;
    assert_eq!(
        published["diagnostics"][0]["message"],
        "column \"boom\" does not exist"
    );
    assert_eq!(
        published["diagnostics"][0]["range"]["start"],
        json!({"line": 1, "character": 7})
    );

    // A line above is added: the failure moves with its statement.
    f.client
        .notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": f.uri, "version": 2}, "contentChanges": [{"text": "-- note\nselect 1;\nselect boom;\n"}]}),
        )
        .await;
    let published = f.client.diagnostics_with(1).await;
    assert_eq!(
        published["diagnostics"][0]["range"]["start"],
        json!({"line": 2, "character": 7})
    );

    // Editing the statement drops it.
    f.client
        .notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": f.uri, "version": 3}, "contentChanges": [{"text": "-- note\nselect 1;\nselect 2;\n"}]}),
        )
        .await;
    let published = f.client.diagnostics_with(0).await;
    assert_eq!(published["version"], 3);
}

#[tokio::test]
async fn failures_of_part_of_a_statement_show_until_that_part_changes() {
    let mut f = fixture_with(
        "pg",
        "select 1;\nselect id frm users;\n",
        Duration::from_millis(10),
        FakeExecutor::default(),
    )
    .await;
    f.client.diagnostics_with(1).await;
    *f.executor.outcome.lock().unwrap() = Some(RunOutcome::Failed {
        index: 0,
        message: "run failed".into(),
        position: Some(3),
    });
    // Only `id frm users` is selected and run.
    f.client
        .request(
            "workspace/executeCommand",
            run_args(
                &f.uri,
                "selection",
                json!({"range": {"start": {"line": 1, "character": 7}, "end": {"line": 1, "character": 19}}}),
            ),
        )
        .await;
    let published = loop {
        let published = f.client.diagnostics_with(1).await;
        if published["diagnostics"][0]["message"] == "run failed" {
            break published;
        }
    };
    assert_eq!(
        published["diagnostics"][0]["range"],
        json!({"start": {"line": 1, "character": 10}, "end": {"line": 1, "character": 13}})
    );
    assert_eq!(
        f.executor.runs.lock().unwrap()[0].statements,
        ["id frm users"]
    );

    // Edits elsewhere keep it; it moves with its text.
    f.client
        .notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": f.uri, "version": 2}, "contentChanges": [{"text": "select 11;\nselect id frm users;\n"}]}),
        )
        .await;
    let published = f.client.diagnostics_with(1).await;
    assert_eq!(published["version"], 2);
    assert_eq!(published["diagnostics"][0]["message"], "run failed");

    // Editing inside the run text drops it; the live check takes over.
    f.client
        .notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": f.uri, "version": 3}, "contentChanges": [{"text": "select 11;\nselect id frm userz;\n"}]}),
        )
        .await;
    let published = loop {
        let published = f.client.diagnostics_with(1).await;
        if published["version"] == 3 {
            break published;
        }
    };
    assert_eq!(
        published["diagnostics"][0]["message"],
        "syntax error at or near \"frm\""
    );
}

#[tokio::test]
async fn runs_trigger_a_fresh_check() {
    let mut f = fixture_with(
        "pg",
        "select 1",
        Duration::from_millis(10),
        FakeExecutor::default(),
    )
    .await;
    f.client.diagnostics_with(0).await;
    f.client
        .request(
            "workspace/executeCommand",
            run_args(&f.uri, "buffer", json!({})),
        )
        .await;
    // The run may have changed the schema: the same statement is checked again.
    for _ in 0..200 {
        if f.executor.checked.lock().unwrap().len() >= 2 {
            break;
        }
        f.client.expect("textDocument/publishDiagnostics").await;
    }
    assert_eq!(
        *f.executor.checked.lock().unwrap(),
        ["select 1", "select 1"]
    );
}

#[tokio::test]
async fn checks_started_before_a_run_do_not_outlive_its_recheck() {
    use std::sync::atomic::Ordering;
    let executor = FakeExecutor::default();
    executor.hold_next_check.store(true, Ordering::SeqCst);
    let mut f = fixture_with(
        "pg",
        "select x from missing;\n",
        Duration::from_millis(10),
        executor,
    )
    .await;
    // The first check sees no table and is still in flight when a run creates it.
    eventually(|| f.executor.holding.load(Ordering::SeqCst)).await;
    f.executor.created.store(true, Ordering::SeqCst);
    f.client
        .request(
            "workspace/executeCommand",
            run_args(&f.uri, "buffer", json!({})),
        )
        .await;
    // Answer the progress request until the run is over.
    while f.client.expect("$/progress").await["value"]["kind"] != "end" {}
    // The re-check after the run finds the table; then the old check returns.
    eventually(|| f.executor.finished_checks.load(Ordering::SeqCst) == 1).await;
    f.executor.release.notify_one();
    eventually(|| f.executor.finished_checks.load(Ordering::SeqCst) == 2).await;
    f.client
        .notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": f.uri, "version": 2}, "contentChanges": [{"text": "select x from missing;\nselect 1;\n"}]}),
        )
        .await;
    let published = loop {
        let published = f.client.expect("textDocument/publishDiagnostics").await;
        if published["version"] == 2 {
            break published;
        }
    };
    // The stale "does not exist" from the first check is not shown.
    assert_eq!(published["diagnostics"], json!([]));
}

fn at(uri: &str, line: u32, character: u32) -> Value {
    json!({"textDocument": {"uri": uri}, "position": {"line": line, "character": character}})
}

#[tokio::test]
async fn completes_columns_of_an_alias() {
    let text = "select u. from users u";
    let mut f = fixture("pg", text).await;
    let items = f
        .client
        .request("textDocument/completion", at(&f.uri, 0, 9))
        .await;
    let labels: Vec<&str> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["id", "name"]);
    assert_eq!(items[0]["detail"], "bigint · u");
    assert_eq!(items[0]["kind"], 5); // Field
}

#[tokio::test]
async fn completes_columns_of_create_index_insert_and_references() {
    let text = "create index bla on users();\n\
                insert into users (id, ) values (1, 'x');\n\
                create table t (u int references shop.users ());";
    let mut f = fixture("pg", text).await;
    for (line, character) in [(0, 26), (1, 23), (2, 45)] {
        let items = f
            .client
            .request("textDocument/completion", at(&f.uri, line, character))
            .await;
        let fields: Vec<&str> = items
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == 5)
            .map(|i| i["label"].as_str().unwrap())
            .collect();
        assert_eq!(fields, ["id", "name"], "line {line}");
    }
}

#[tokio::test]
async fn completes_columns_of_the_altered_table() {
    let text = "alter table users alter column ;\n\
                alter table if exists users drop column if exists ;\n\
                alter table users add check (users.);";
    let mut f = fixture("pg", text).await;
    for (line, character) in [(0, 31), (1, 50), (2, 35)] {
        let items = f
            .client
            .request("textDocument/completion", at(&f.uri, line, character))
            .await;
        let fields: Vec<&str> = items
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == 5)
            .map(|i| i["label"].as_str().unwrap())
            .collect();
        assert_eq!(fields, ["id", "name"], "line {line}");
    }
}

#[tokio::test]
async fn completion_without_a_catalog_still_offers_keywords() {
    let mut f = fixture("offline", "sel").await;
    let items = f
        .client
        .request("textDocument/completion", at(&f.uri, 0, 3))
        .await;
    let labels: Vec<&str> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(labels.contains(&"SELECT"));
    // Unbound files get nothing.
    let mut loose = fixture_unbound().await;
    let none = loose
        .0
        .request("textDocument/completion", at(&loose.1, 0, 0))
        .await;
    assert_eq!(none, Value::Null);
}

/// A client with one open file outside any connection: (client, uri, dir).
async fn fixture_unbound() -> (
    Client<impl AsyncRead + Unpin, impl AsyncWrite + Unpin>,
    String,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().unwrap();
    let docs = Documents::new(dir.path());
    let mut client = connect(context(&docs));
    client.initialize().await;
    let uri = uri(&dir.path().join("loose.sql"));
    client
        .notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": "sql", "version": 1, "text": "select 1"}}),
        )
        .await;
    eventually(|| docs.get(&uri).is_some()).await;
    (client, uri, dir)
}

#[tokio::test]
async fn hovers_columns_and_reveals_tables() {
    let text = "select u.name from users u";
    let mut f = fixture("pg", text).await;
    let hover = f
        .client
        .request("textDocument/hover", at(&f.uri, 0, 10))
        .await;
    assert_eq!(hover["contents"]["kind"], "markdown");
    assert_eq!(
        hover["contents"]["value"],
        "**shop.users.name**\n\n`name` text\n"
    );
    assert_eq!(
        hover["range"],
        json!({"start": {"line": 0, "character": 9}, "end": {"line": 0, "character": 13}})
    );
    // Nothing to say about keywords.
    let nothing = f
        .client
        .request("textDocument/hover", at(&f.uri, 0, 2))
        .await;
    assert_eq!(nothing, Value::Null);

    // Definition on the table name reveals it; the cursor stays on the name.
    let definition = f
        .client
        .request("textDocument/definition", at(&f.uri, 0, 21))
        .await;
    assert_eq!(definition["uri"], f.uri);
    assert_eq!(
        definition["range"]["start"],
        json!({"line": 0, "character": 19})
    );
    assert_eq!(
        *f.executor.revealed.lock().unwrap(),
        [("pg".to_owned(), "shop".to_owned(), "users".to_owned())]
    );
    // A keyword has no definition.
    let none = f
        .client
        .request("textDocument/definition", at(&f.uri, 0, 1))
        .await;
    assert_eq!(none, Value::Null);
}

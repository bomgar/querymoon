//! The language server: document synchronisation, buffer information, and running
//! SQL (commands, code actions, progress, diagnostics).

use crate::analysis::SqlAnalysis;
use crate::analysis::tolerant::Tolerant;
use crate::diagnostics::{DocumentDiagnostics, RunFailure, remap};
use crate::documents::Documents;
use crate::execute::{
    ABORT_EDITS_COMMAND, ANALYZE_COMMAND, APPLY_EDITS_COMMAND, CANCEL_COMMAND, COMMIT_COMMAND,
    CheckUnavailable, Confirmed, DocumentArgs, EXPLAIN_COMMAND, EditsArgs, Executor,
    PlannedStatement, ROLLBACK_COMMAND, RUN_COMMAND, RunArgs, RunMode, RunOutcome, RunRequest,
    TOGGLE_AUTO_COMMIT_COMMAND, TransactionAction, plan,
};
use crate::format::{self, Indent, Scope};
use crate::intelligence;
use crate::position::Encoding;
use crate::position::offset_of;
use crate::run_state::{RunStateNotification, RunTracker};
use crate::unfiltered::{self, ConfirmRun, ConfirmRunParams};
use querymoon_db::config::{ConnectionId, UnfilteredWrites};
use querymoon_db::split::Dialect;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tower_lsp_server::jsonrpc::{Error, Result};
use tower_lsp_server::ls_types::{
    CodeAction, CodeActionOrCommand, CodeActionParams, CodeActionProviderCapability,
    CodeActionResponse, Command, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, ExecuteCommandOptions, ExecuteCommandParams, InitializeParams,
    InitializeResult, InitializedParams, LSPAny, MessageType, ProgressToken, ServerCapabilities,
    ServerInfo, TextDocumentSyncCapability, TextDocumentSyncKind, TextDocumentSyncOptions, Uri,
};
use tower_lsp_server::ls_types::{
    CompletionOptions, CompletionParams, CompletionResponse, DocumentFormattingParams,
    DocumentRangeFormattingParams, Documentation, FormattingOptions, GotoDefinitionParams,
    GotoDefinitionResponse, Hover, HoverContents, HoverParams, HoverProviderCapability, Location,
    MarkedString, OneOf, Range, TextEdit,
};
use tower_lsp_server::{Client, LanguageServer, LspService};

/// Name the server reports and the Neovim client uses.
pub const SERVER_NAME: &str = "querymoon";

/// Client-side command (registered by the app's Neovim plugin) that formats the
/// range in its argument: it asks for `textDocument/rangeFormatting` with the
/// buffer's indentation settings, which code action requests do not carry.
pub const FORMAT_COMMAND: &str = "querymoon.format";

/// Message for running SQL in a file that belongs to no connection.
pub const NOT_BOUND: &str = "This file belongs to no connection, so there is nothing to run it \
    on. SQL runs in files under connections/<id>/sql/ in the working directory: open one from \
    the connection tree, or create one (right-click a connection: New SQL file…).";

#[derive(Deserialize)]
struct HistoryParams {
    uri: String,
    action: crate::execute::HistoryAction,
}

/// Parameters of the `querymoon/bufferInfo` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BufferInfoParams {
    pub uri: Uri,
}

/// Result of the `querymoon/bufferInfo` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BufferInfo {
    /// The connection the buffer belongs to (from its location), if any.
    pub connection_id: Option<String>,
}

/// What every client session of the server shares with the app.
#[derive(Clone)]
pub struct Context {
    pub documents: Documents,
    pub executor: Arc<dyn Executor>,
    /// How long typing must pause before statements are checked.
    pub check_delay: Duration,
    /// How SQL around the cursor is understood (replaceable).
    pub analysis: Arc<dyn SqlAnalysis>,
}

/// The usual [`Context::check_delay`].
pub const CHECK_DELAY: Duration = Duration::from_millis(500);

impl Context {
    /// A context with the usual check delay.
    #[must_use]
    pub fn new(documents: Documents, executor: Arc<dyn Executor>) -> Self {
        Self {
            documents,
            executor,
            check_delay: CHECK_DELAY,
            analysis: Arc::new(Tolerant),
        }
    }
}

/// Settings negotiated with one client.
#[derive(Default)]
struct Negotiated {
    encoding: Mutex<Encoding>,
    progress: AtomicBool,
}

/// Everything a client session's tasks need (cheap to clone).
#[derive(Clone)]
struct Shared {
    client: Client,
    context: Context,
    negotiated: Arc<Negotiated>,
    diagnostics: Arc<Mutex<HashMap<String, DocumentDiagnostics>>>,
}

impl Shared {
    fn encoding(&self) -> Encoding {
        *self
            .negotiated
            .encoding
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, HashMap<String, DocumentDiagnostics>> {
        self.diagnostics
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Publishes the document's current diagnostics (run failure + check results).
    async fn publish(&self, uri: &str) {
        let Ok(parsed) = Uri::from_str(uri) else {
            return;
        };
        let Some(document) = self.context.documents.get(uri) else {
            return;
        };
        let Some(dialect) = document
            .connection
            .as_ref()
            .and_then(|c| self.context.executor.dialect(c).ok())
        else {
            return;
        };
        let encoding = self.encoding();
        let diagnostics = {
            let mut state = self.state();
            let entry = state.entry(uri.to_owned()).or_default();
            entry.prune(&document.text, dialect);
            entry.compose(&document.text, dialect, encoding)
        };
        self.client
            .publish_diagnostics(parsed, diagnostics, Some(document.version))
            .await;
    }

    /// Text, connection, dialect and byte offset for a position in a document.
    fn locate(
        &self,
        uri: &str,
        position: tower_lsp_server::ls_types::Position,
    ) -> Option<(
        String,
        querymoon_db::config::ConnectionId,
        querymoon_db::split::Dialect,
        usize,
    )> {
        let document = self.context.documents.get(uri)?;
        let connection = document.connection?;
        let dialect = self.context.executor.dialect(&connection).ok()?;
        let offset = offset_of(&document.text, position, self.encoding());
        Some((document.text, connection, dialect, offset))
    }

    /// A document's dialect: its connection's; `None` without one (formatting
    /// then checks its result against every dialect).
    fn dialect_of(
        &self,
        document: &crate::documents::Document,
    ) -> Option<querymoon_db::split::Dialect> {
        document
            .connection
            .as_ref()
            .and_then(|c| self.context.executor.dialect(c).ok())
    }

    /// Formatting edits for a document, or `None` when it is not open or the
    /// result would change more than whitespace.
    fn format(
        &self,
        uri: &str,
        options: &FormattingOptions,
        scope: Option<Range>,
    ) -> Option<Vec<TextEdit>> {
        let document = self.context.documents.get(uri)?;
        let dialect = self.dialect_of(&document);
        let encoding = self.encoding();
        let text = &document.text;
        let scope = match scope {
            Some(range) => Scope::Range(
                offset_of(text, range.start, encoding)..offset_of(text, range.end, encoding),
            ),
            None => Scope::Document,
        };
        let indent = Indent::new(options.tab_size, options.insert_spaces);
        let edits = format::format(text, dialect, &indent, &scope)?;
        Some(
            edits
                .into_iter()
                .map(|edit| TextEdit {
                    range: Range::new(
                        crate::position::position_of(text, edit.range.start, encoding),
                        crate::position::position_of(text, edit.range.end, encoding),
                    ),
                    new_text: edit.text,
                })
                .collect(),
        )
    }

    /// Checks the document's statements once typing has paused.
    fn schedule_check(&self, uri: &str) {
        let generation = {
            let mut state = self.state();
            let entry = state.entry(uri.to_owned()).or_default();
            entry.generation += 1;
            entry.generation
        };
        let shared = self.clone();
        let uri = uri.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(shared.context.check_delay).await;
            if shared.is_current(&uri, generation) {
                shared.check(&uri, generation).await;
            }
        });
    }

    fn is_current(&self, uri: &str, generation: u64) -> bool {
        self.state()
            .get(uri)
            .is_some_and(|d| d.generation == generation)
    }

    /// Checks the statements not checked yet, then publishes (if still current).
    async fn check(&self, uri: &str, generation: u64) {
        let Some(document) = self.context.documents.get(uri) else {
            return;
        };
        let Some(connection) = document.connection.clone() else {
            return;
        };
        let Ok(dialect) = self.context.executor.dialect(&connection) else {
            return;
        };
        let (unchecked, epoch) = self.state().get(uri).map_or_else(
            || (Vec::new(), 0),
            |d| (d.unchecked(&document.text, dialect), d.epoch),
        );
        if !unchecked.is_empty() {
            match self
                .context
                .executor
                .check(&connection, unchecked.clone())
                .await
            {
                Ok(problems) => {
                    // A run may have changed the schema meanwhile: then the
                    // results are stale and the re-check it scheduled decides.
                    if let Some(entry) = self.state().get_mut(uri) {
                        entry.store_checked(epoch, unchecked.into_iter().zip(problems));
                    }
                }
                Err(CheckUnavailable { notice }) => {
                    if let Some(notice) = notice {
                        self.client.show_message(MessageType::WARNING, notice).await;
                    }
                }
            }
        }
        if self.is_current(uri, generation) {
            self.publish(uri).await;
        }
    }

    /// Shows that `statement` (planned in `planned_text`) failed, where its text is
    /// now: the document may have been edited while it ran.
    async fn record_failure(
        &self,
        uri: &str,
        planned_text: &str,
        statement: &PlannedStatement,
        message: &str,
        position: Option<usize>,
    ) {
        let planned_range = statement.start..statement.start + statement.sql.len();
        let Some(range) = self
            .context
            .documents
            .get(uri)
            .and_then(|current| remap(&planned_range, planned_text, &current.text))
        else {
            return;
        };
        self.state().entry(uri.to_owned()).or_default().run_failure = Some(RunFailure {
            range,
            sql: statement.sql.clone(),
            message: message.to_owned(),
            position,
        });
        self.publish(uri).await;
    }

    /// After a run, the schema may have changed: check every document of the
    /// connection again.
    fn recheck_connection(&self, connection: &querymoon_db::config::ConnectionId) {
        let uris: Vec<String> = {
            let mut state = self.state();
            state
                .iter_mut()
                .filter(|(uri, _)| {
                    self.context
                        .documents
                        .get(uri)
                        .is_some_and(|d| d.connection.as_ref() == Some(connection))
                })
                .map(|(uri, entry)| {
                    entry.invalidate_checks();
                    uri.clone()
                })
                .collect()
        };
        for uri in uris {
            self.schedule_check(&uri);
        }
    }
}

/// The language server state for one client.
pub struct Backend {
    shared: Shared,
}

fn path_of(uri: &Uri) -> Option<std::path::PathBuf> {
    uri.to_file_path().map(std::borrow::Cow::into_owned)
}

fn single_argument<T: serde::de::DeserializeOwned>(params: ExecuteCommandParams) -> Result<T> {
    let argument = params
        .arguments
        .into_iter()
        .next()
        .ok_or_else(|| Error::invalid_params("missing command argument"))?;
    serde_json::from_value(argument).map_err(|e| Error::invalid_params(e.to_string()))
}

static NEXT_PROGRESS: AtomicU64 = AtomicU64::new(1);

/// Starts work-done progress for a run, if the client supports it.
async fn begin_progress(
    client: &Client,
    supported: bool,
    total: usize,
) -> Option<
    tower_lsp_server::OngoingProgress<tower_lsp_server::Bounded, tower_lsp_server::NotCancellable>,
> {
    if !supported {
        return None;
    }
    let token = ProgressToken::String(format!(
        "querymoon-run-{}",
        NEXT_PROGRESS.fetch_add(1, Ordering::Relaxed)
    ));
    client.create_work_done_progress(token.clone()).await.ok()?;
    let message = if total == 1 {
        "1 statement".to_owned()
    } else {
        format!("{total} statements")
    };
    Some(
        client
            .progress(token, "Running SQL")
            .with_percentage(0)
            .with_message(message)
            .begin()
            .await,
    )
}

static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

/// Tells the client the state of a run's statements, for its sign column.
struct RunSigns<'a> {
    shared: &'a Shared,
    uri: &'a str,
    run: u64,
    planned_text: &'a str,
    planned: &'a [PlannedStatement],
    tracker: Mutex<RunTracker>,
    /// The statements' ranges, worked out when the run is first reported.
    ranges: Mutex<Option<Vec<Option<Range>>>>,
}

impl<'a> RunSigns<'a> {
    fn new(
        shared: &'a Shared,
        uri: &'a str,
        planned_text: &'a str,
        planned: &'a [PlannedStatement],
    ) -> Self {
        Self {
            shared,
            uri,
            run: NEXT_RUN.fetch_add(1, Ordering::Relaxed),
            planned_text,
            planned,
            tracker: Mutex::new(RunTracker::new(planned.len())),
            ranges: Mutex::new(None),
        }
    }

    async fn started(&self, index: usize) {
        self.tracker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .started(index);
        self.send().await;
    }

    async fn finished(&self, outcome: &RunOutcome) {
        let reported = {
            let mut tracker = self.tracker.lock().unwrap_or_else(PoisonError::into_inner);
            tracker.finished(outcome);
            tracker.reported(outcome)
        };
        if reported {
            self.send().await;
        }
    }

    async fn send(&self) {
        let ranges = {
            let mut ranges = self.ranges.lock().unwrap_or_else(PoisonError::into_inner);
            ranges
                .get_or_insert_with(|| {
                    // The document may have been edited since the run was planned.
                    let current = self
                        .shared
                        .context
                        .documents
                        .get(self.uri)
                        .map_or_else(|| self.planned_text.to_owned(), |d| d.text);
                    crate::run_state::ranges(
                        self.planned,
                        self.planned_text,
                        &current,
                        self.shared.encoding(),
                    )
                })
                .clone()
        };
        let params = self
            .tracker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .params(self.uri, self.run, &ranges);
        self.shared
            .client
            .send_notification::<RunStateNotification>(params)
            .await;
    }
}

/// Runs SQL for a document: plans, hands the run to the executor, reports progress
/// and publishes a diagnostic if a statement fails.
async fn run(shared: Shared, args: RunArgs, explain: Option<querymoon_db::explain::Mode>) {
    let client = shared.client.clone();
    let context = shared.context.clone();
    if Uri::from_str(&args.uri).is_err() {
        client
            .show_message(MessageType::ERROR, format!("Invalid URI: {}", args.uri))
            .await;
        return;
    }
    let Some(document) = context.documents.get(&args.uri) else {
        client
            .show_message(MessageType::ERROR, "The document is not open")
            .await;
        return;
    };
    let Some(connection) = document.connection.clone() else {
        client.show_message(MessageType::ERROR, NOT_BOUND).await;
        return;
    };
    let dialect = match context.executor.dialect(&connection) {
        Ok(dialect) => dialect,
        Err(err) => {
            client.show_message(MessageType::ERROR, err).await;
            return;
        }
    };
    let encoding = shared.encoding();
    let planned: Vec<PlannedStatement> = match plan(&document.text, dialect, &args, encoding) {
        Ok(planned) => planned,
        Err(err) => {
            client.show_message(MessageType::WARNING, err).await;
            return;
        }
    };
    if explain.is_some() && planned.len() != 1 {
        client
            .show_message(
                MessageType::WARNING,
                "Select exactly one SQL statement for a plan",
            )
            .await;
        return;
    }
    // A plan command never changes data.
    let confirmed = if explain.is_some() {
        None
    } else {
        match confirm_writes(&shared, &connection, &document.text, &planned, dialect).await {
            Ok(confirmed) => confirmed,
            Err(NotConfirmed) => return,
        }
    };
    // A new run replaces the last run's failure.
    if let Some(entry) = shared.state().get_mut(&args.uri) {
        entry.run_failure = None;
    }
    shared.publish(&args.uri).await;
    let total = planned.len();
    let supported = shared.negotiated.progress.load(Ordering::Relaxed);
    let progress = begin_progress(&client, supported, total).await;
    let (sink, mut started) = tokio::sync::mpsc::unbounded_channel();
    let signs = RunSigns::new(&shared, &args.uri, &document.text, &planned);
    let request = RunRequest {
        explain,
        uri: args.uri.clone(),
        path: document.path.clone(),
        connection: connection.clone(),
        originals: planned.iter().map(|p| p.original.clone()).collect(),
        statements: planned.iter().map(|p| p.sql.clone()).collect(),
        confirmed,
    };
    let report = async {
        while let Some(index) = started.recv().await {
            signs.started(index).await;
            if let Some(progress) = &progress {
                let percentage = u32::try_from(index * 100 / total.max(1)).unwrap_or(100);
                progress
                    .report_with_message(format!("statement {}/{total}", index + 1), percentage)
                    .await;
            }
        }
    };
    let (outcome, ()) = tokio::join!(context.executor.run(request, sink), report);
    signs.finished(&outcome).await;
    let summary = report_outcome(&shared, &args.uri, &document.text, &planned, outcome).await;
    if let Some(progress) = progress {
        progress.finish_with_message(summary).await;
    }
    if explain.is_none() {
        shared.recheck_connection(&connection);
    }
}

/// Shows how a run ended (a failure as a diagnostic, a rejection as a message);
/// returns the last progress message.
async fn report_outcome(
    shared: &Shared,
    uri: &str,
    text: &str,
    planned: &[PlannedStatement],
    outcome: RunOutcome,
) -> String {
    match outcome {
        RunOutcome::Completed => "done".to_owned(),
        RunOutcome::Failed {
            index,
            message,
            position,
        } => {
            if let Some(statement) = planned.get(index) {
                shared
                    .record_failure(uri, text, statement, &message, position)
                    .await;
            }
            format!("failed: {message}")
        }
        RunOutcome::Cancelled => "cancelled".to_owned(),
        RunOutcome::Rejected(message) => {
            shared
                .client
                .show_message(MessageType::ERROR, &message)
                .await;
            format!("not run: {message}")
        }
    }
}

/// A run stops before it starts.
struct NotConfirmed;

/// Before a run: writes without `WHERE` are refused or confirmed by the user,
/// as the connection is set up (decision record 0056). No answer (no prompt, or
/// the client went away) never runs them.
async fn confirm_writes(
    shared: &Shared,
    connection: &ConnectionId,
    text: &str,
    planned: &[PlannedStatement],
    dialect: Dialect,
) -> std::result::Result<Option<Confirmed>, NotConfirmed> {
    let found = unfiltered::find(text, planned, dialect);
    if found.is_empty() {
        return Ok(None);
    }
    let client = &shared.client;
    let check = match shared.context.executor.write_check(connection) {
        Ok(check) => check,
        Err(err) => {
            client.show_message(MessageType::ERROR, err).await;
            return Err(NotConfirmed);
        }
    };
    match check.setting {
        UnfilteredWrites::Allow => Ok(None),
        UnfilteredWrites::Refuse => {
            let message = unfiltered::refusal(&check.label, &found);
            client.show_message(MessageType::ERROR, message).await;
            Err(NotConfirmed)
        }
        UnfilteredWrites::Ask => {
            let params = ConfirmRunParams {
                connection: check.label,
                statements: found,
            };
            match client.send_request::<ConfirmRun>(params).await {
                Ok(answer) if answer.run => Ok(Some(Confirmed {
                    target: check.target,
                    remember: answer.remember,
                })),
                Ok(_) => Err(NotConfirmed),
                Err(err) => {
                    let message = format!("Not run, cannot ask for confirmation: {err}");
                    client.show_message(MessageType::ERROR, message).await;
                    Err(NotConfirmed)
                }
            }
        }
    }
}

/// A code action that formats the statements touching `range` (the client's
/// [`FORMAT_COMMAND`]).
fn format_action(title: &str, range: Range) -> CodeActionOrCommand {
    CodeActionOrCommand::CodeAction(CodeAction {
        title: title.to_owned(),
        command: Some(Command {
            title: title.to_owned(),
            command: FORMAT_COMMAND.to_owned(),
            arguments: Some(vec![serde_json::json!({ "range": range })]),
        }),
        ..CodeAction::default()
    })
}

/// A code action that runs SQL.
fn run_action(command: &str, title: &str, args: &RunArgs) -> CodeActionOrCommand {
    CodeActionOrCommand::CodeAction(CodeAction {
        title: title.to_owned(),
        command: Some(Command {
            title: title.to_owned(),
            command: command.to_owned(),
            arguments: Some(vec![serde_json::to_value(args).unwrap_or_default()]),
        }),
        ..CodeAction::default()
    })
}

#[allow(clippy::unused_async_trait_impl, clippy::unused_async)] // Handlers are async by protocol.
impl Backend {
    async fn history(&self, params: HistoryParams) -> Result<Vec<crate::execute::HistoryEntry>> {
        let connection = self
            .shared
            .context
            .documents
            .get(&params.uri)
            .and_then(|doc| doc.connection)
            .ok_or_else(|| Error::invalid_params(NOT_BOUND))?;
        self.shared
            .context
            .executor
            .history(connection, params.action)
            .await
            .map_err(Error::invalid_params)
    }

    /// Answers `querymoon/bufferInfo`; works for documents that are not open, too.
    ///
    /// # Errors
    ///
    /// Never; the signature is what custom LSP methods require.
    pub async fn buffer_info(&self, params: BufferInfoParams) -> Result<BufferInfo> {
        let connection = match self.shared.context.documents.get(params.uri.as_str()) {
            Some(doc) => doc.connection,
            None => path_of(&params.uri).and_then(|p| {
                crate::binding::connection_for(&p, self.shared.context.documents.working_dir())
            }),
        };
        Ok(BufferInfo {
            connection_id: connection.map(|c| c.to_string()),
        })
    }
}

impl Backend {
    /// The connection of a command's document; tells the user when it has none.
    async fn connection_of(
        &self,
        args: &DocumentArgs,
    ) -> Option<querymoon_db::config::ConnectionId> {
        let connection = self
            .shared
            .context
            .documents
            .get(&args.uri)
            .and_then(|d| d.connection);
        if connection.is_none() {
            self.shared
                .client
                .show_message(MessageType::ERROR, NOT_BOUND)
                .await;
        }
        connection
    }
}

#[allow(clippy::unused_async_trait_impl)] // Handlers are async by protocol.
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        let encoding = Encoding::negotiate(
            params
                .capabilities
                .general
                .as_ref()
                .and_then(|g| g.position_encodings.as_deref()),
        );
        *self
            .shared
            .negotiated
            .encoding
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = encoding;
        let progress = params
            .capabilities
            .window
            .as_ref()
            .and_then(|w| w.work_done_progress)
            .unwrap_or(false);
        self.shared
            .negotiated
            .progress
            .store(progress, Ordering::Relaxed);
        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                position_encoding: Some(encoding.kind()),
                // Options, not a bare kind: clients read a bare kind as
                // "send didSave too", which this server does not handle.
                text_document_sync: Some(TextDocumentSyncCapability::Options(
                    TextDocumentSyncOptions {
                        open_close: Some(true),
                        change: Some(TextDocumentSyncKind::FULL),
                        ..TextDocumentSyncOptions::default()
                    },
                )),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                completion_provider: Some(CompletionOptions {
                    trigger_characters: Some(vec![".".to_owned()]),
                    ..CompletionOptions::default()
                }),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                definition_provider: Some(OneOf::Left(true)),
                document_formatting_provider: Some(OneOf::Left(true)),
                document_range_formatting_provider: Some(OneOf::Left(true)),
                execute_command_provider: Some(ExecuteCommandOptions {
                    commands: [
                        RUN_COMMAND,
                        EXPLAIN_COMMAND,
                        ANALYZE_COMMAND,
                        CANCEL_COMMAND,
                        COMMIT_COMMAND,
                        ROLLBACK_COMMAND,
                        TOGGLE_AUTO_COMMIT_COMMAND,
                        APPLY_EDITS_COMMAND,
                        ABORT_EDITS_COMMAND,
                    ]
                    .map(str::to_owned)
                    .to_vec(),
                    ..ExecuteCommandOptions::default()
                }),
                ..ServerCapabilities::default()
            },
            server_info: Some(ServerInfo {
                name: SERVER_NAME.to_owned(),
                version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            }),
            offset_encoding: None,
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.shared
            .client
            .log_message(MessageType::INFO, "querymoon language server ready")
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let doc = params.text_document;
        self.shared.context.documents.open(
            doc.uri.as_str(),
            path_of(&doc.uri),
            doc.version,
            doc.text,
        );
        self.shared.schedule_check(doc.uri.as_str());
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        // Full sync: the last change carries the whole text.
        if let Some(change) = params.content_changes.into_iter().last() {
            let uri = params.text_document.uri.as_str();
            let documents = &self.shared.context.documents;
            // Held while the text changes, so no publish sees the failure moved
            // but the text not yet (nothing locks documents, then this).
            let mut state = self.shared.state();
            if let Some(old) = documents.get(uri)
                && let Some(entry) = state.get_mut(uri)
            {
                entry.edited(&old.text, &change.text);
            }
            documents.change(uri, params.text_document.version, change.text);
            drop(state);
            self.shared
                .schedule_check(params.text_document.uri.as_str());
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri.as_str();
        self.shared.context.documents.close(uri);
        self.shared.state().remove(uri);
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let position = params.text_document_position;
        let Some((text, connection, dialect, offset)) = self
            .shared
            .locate(position.text_document.uri.as_str(), position.position)
        else {
            return Ok(None);
        };
        let context = self
            .shared
            .context
            .analysis
            .completion_context(&text, offset, dialect);
        let items = match self.shared.context.executor.catalog(&connection).await {
            Ok(catalog) => intelligence::complete(&context, &catalog, dialect),
            // Without a catalog, keywords still help.
            Err(_) => intelligence::complete(
                &context,
                &querymoon_db::driver::catalog::Catalog::default(),
                dialect,
            ),
        };
        Ok(Some(CompletionResponse::Array(items)))
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let position = params.text_document_position_params;
        let Some((text, connection, dialect, offset)) = self
            .shared
            .locate(position.text_document.uri.as_str(), position.position)
        else {
            return Ok(None);
        };
        let Some(reference) = self
            .shared
            .context
            .analysis
            .reference_at(&text, offset, dialect)
        else {
            return Ok(None);
        };
        let Ok(catalog) = self.shared.context.executor.catalog(&connection).await else {
            return Ok(None);
        };
        let Some(resolved) = intelligence::resolve(&reference, &catalog) else {
            return Ok(None);
        };
        let encoding = self.shared.encoding();
        Ok(
            intelligence::hover(&resolved, &reference, &catalog).map(|doc| Hover {
                contents: match doc {
                    Documentation::MarkupContent(m) => HoverContents::Markup(m),
                    Documentation::String(s) => HoverContents::Scalar(MarkedString::String(s)),
                },
                range: Some(Range::new(
                    crate::position::position_of(&text, reference.range.start, encoding),
                    crate::position::position_of(&text, reference.range.end, encoding),
                )),
            }),
        )
    }

    /// Reveals the table in the tree; the "location" is the name itself, so the
    /// cursor stays where it is.
    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let position = params.text_document_position_params;
        let uri = position.text_document.uri.clone();
        let Some((text, connection, dialect, offset)) =
            self.shared.locate(uri.as_str(), position.position)
        else {
            return Ok(None);
        };
        let Some(reference) = self
            .shared
            .context
            .analysis
            .reference_at(&text, offset, dialect)
        else {
            return Ok(None);
        };
        let Ok(catalog) = self.shared.context.executor.catalog(&connection).await else {
            return Ok(None);
        };
        let Some((schema, relation)) = intelligence::resolve(&reference, &catalog)
            .and_then(|r| intelligence::relation_target(&r))
        else {
            return Ok(None);
        };
        self.shared
            .context
            .executor
            .reveal(&connection, &schema, &relation);
        let encoding = self.shared.encoding();
        Ok(Some(GotoDefinitionResponse::Scalar(Location {
            uri,
            range: Range::new(
                crate::position::position_of(&text, reference.range.start, encoding),
                crate::position::position_of(&text, reference.range.start, encoding),
            ),
        })))
    }

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri = params.text_document.uri.as_str().to_owned();
        let Some(document) = self.shared.context.documents.get(&uri) else {
            return Ok(None);
        };
        let range = params.range;
        let cursor = range.start == range.end;
        let mut actions = Vec::new();
        if let Some(connection) = &document.connection {
            let args = RunArgs {
                uri: uri.clone(),
                mode: if cursor {
                    RunMode::Statement
                } else {
                    RunMode::Selection
                },
                position: cursor.then_some(range.start),
                range: (!cursor).then_some(range),
                first_line_bytes: None,
            };
            actions.push(run_action(
                RUN_COMMAND,
                if cursor {
                    "Run statement"
                } else {
                    "Run selection"
                },
                &args,
            ));
            actions.push(run_action(
                RUN_COMMAND,
                "Run file",
                &RunArgs {
                    uri,
                    mode: RunMode::Buffer,
                    position: None,
                    range: None,
                    first_line_bytes: None,
                },
            ));
            if let Some(dialect) = self.shared.dialect_of(&document)
                && let Ok(planned) = plan(&document.text, dialect, &args, self.shared.encoding())
                && let [statement] = planned.as_slice()
            {
                use querymoon_db::explain::{Mode, validate};
                if validate(&statement.sql, dialect, Mode::Estimate).is_ok() {
                    actions.push(run_action(
                        EXPLAIN_COMMAND,
                        "Explain (estimated plan)",
                        &args,
                    ));
                }
                if validate(&statement.sql, dialect, Mode::Analyze).is_ok()
                    && self
                        .shared
                        .context
                        .executor
                        .supports_analyze(connection)
                        .await
                {
                    actions.push(run_action(
                        ANALYZE_COMMAND,
                        "Analyze (executes read-only query)",
                        &args,
                    ));
                }
            }
        }
        let encoding = self.shared.encoding();
        let text = &document.text;
        let offsets = offset_of(text, range.start, encoding)..offset_of(text, range.end, encoding);
        let dialect = self.shared.dialect_of(&document);
        let dialect = dialect.unwrap_or(querymoon_db::split::Dialect::Postgres);
        if format::has_statement(text, dialect, &Scope::Range(offsets)) {
            actions.push(format_action(
                if cursor {
                    "Format statement"
                } else {
                    "Format selection"
                },
                range,
            ));
        }
        Ok((!actions.is_empty()).then_some(actions))
    }

    async fn formatting(&self, params: DocumentFormattingParams) -> Result<Option<Vec<TextEdit>>> {
        Ok(self
            .shared
            .format(params.text_document.uri.as_str(), &params.options, None))
    }

    async fn range_formatting(
        &self,
        params: DocumentRangeFormattingParams,
    ) -> Result<Option<Vec<TextEdit>>> {
        Ok(self.shared.format(
            params.text_document.uri.as_str(),
            &params.options,
            Some(params.range),
        ))
    }

    async fn execute_command(&self, params: ExecuteCommandParams) -> Result<Option<LSPAny>> {
        match params.command.as_str() {
            RUN_COMMAND | EXPLAIN_COMMAND | ANALYZE_COMMAND => {
                let explain = match params.command.as_str() {
                    EXPLAIN_COMMAND => Some(querymoon_db::explain::Mode::Estimate),
                    ANALYZE_COMMAND => Some(querymoon_db::explain::Mode::Analyze),
                    _ => None,
                };
                let args: RunArgs = single_argument(params)?;
                // Runs in the background: the request returns at once, progress and
                // diagnostics follow, and cancelling stays possible meanwhile.
                tokio::spawn(run(self.shared.clone(), args, explain));
                Ok(None)
            }
            CANCEL_COMMAND => {
                let args: DocumentArgs = single_argument(params)?;
                if let Some(connection) = self.connection_of(&args).await {
                    self.shared.context.executor.cancel(&connection).await;
                }
                Ok(None)
            }
            APPLY_EDITS_COMMAND | ABORT_EDITS_COMMAND => {
                let apply = params.command == APPLY_EDITS_COMMAND;
                let args: EditsArgs = single_argument(params)?;
                let executor = &self.shared.context.executor;
                let result = if apply {
                    executor.apply_edits(args.id).await
                } else {
                    executor.abort_edits(args.id).await
                };
                let (kind, message, done) = match result {
                    Ok(message) => (MessageType::INFO, message, true),
                    Err(message) => (MessageType::ERROR, message, false),
                };
                self.shared.client.show_message(kind, message.clone()).await;
                // The preview closes either way; the answer says how it went.
                Ok(Some(serde_json::json!({ "ok": done, "message": message })))
            }
            command => {
                let Some(action) = TransactionAction::of_command(command) else {
                    return Err(Error::invalid_params(format!("unknown command {command}")));
                };
                let args: DocumentArgs = single_argument(params)?;
                if let Some(connection) = self.connection_of(&args).await {
                    let executor = &self.shared.context.executor;
                    let (kind, message) = match executor.transaction(&connection, action).await {
                        Ok(message) => (MessageType::INFO, message),
                        Err(message) => (MessageType::ERROR, message),
                    };
                    self.shared.client.show_message(kind, message).await;
                }
                Ok(None)
            }
        }
    }
}

/// Builds the LSP service for one client connection.
#[must_use]
pub fn service(context: Context) -> (LspService<Backend>, tower_lsp_server::ClientSocket) {
    LspService::build(move |client| Backend {
        shared: Shared {
            client,
            context: context.clone(),
            negotiated: Arc::default(),
            diagnostics: Arc::default(),
        },
    })
    .custom_method("querymoon/history", Backend::history)
    .custom_method("querymoon/bufferInfo", Backend::buffer_info)
    .finish()
}

/// Serves one client over the given streams until it disconnects.
pub async fn serve<I, O>(input: I, output: O, context: Context)
where
    I: tokio::io::AsyncRead + Unpin,
    O: tokio::io::AsyncWrite,
{
    let (service, socket) = service(context);
    tower_lsp_server::Server::new(input, output, socket)
        .serve(service)
        .await;
}

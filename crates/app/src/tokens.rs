//! Passwords printed by a command (`password = { command = [...] }`, decision
//! record 0050): kept in memory per connection, server, TLS mode and command
//! until the server rejects them. Actions that need one at the same time share a run,
//! so one browser login opens; the frontend shows it and can cancel it.

use crate::password_command::{self, Launch};
use querymoon_db::config::{ConnectionId, SslMode};
use querymoon_db::driver::TokenSource;
use querymoon_lsp::execute::BoxFuture;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Tauri event carrying a [`PasswordCommandEvent`].
pub const PASSWORD_COMMAND_EVENT: &str = "password-command";

/// Why an action fails when the command it waits for is cancelled.
pub const CANCELLED: &str = "the password command was cancelled";

/// What a token is good for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub connection: ConnectionId,
    /// User, host and port.
    pub server: String,
    /// Weaker TLS exposes the token, so another mode needs approval again.
    pub ssl_mode: SslMode,
    pub directory: std::path::PathBuf,
    pub command: Vec<String>,
}

/// A running password command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PasswordCommand {
    /// Identifies the run when cancelling it.
    pub run_id: u64,
    /// The connection's name for users.
    pub label: String,
    pub server: String,
    pub ssl_mode: SslMode,
    pub directory: String,
    pub needs_approval: bool,
    /// The program and its arguments.
    pub command: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum PasswordCommandEvent {
    Started(PasswordCommand),
    #[serde(rename_all = "camelCase")]
    Finished {
        run_id: u64,
    },
}

/// Where the events go (the Tauri glue emits them to the webview).
pub type EventSink = Arc<dyn Fn(PasswordCommandEvent) + Send + Sync>;

struct Run {
    key: Key,
    shown: PasswordCommand,
    waiters: Vec<oneshot::Sender<Result<String, String>>>,
    approval: Option<oneshot::Sender<()>>,
    cancel: oneshot::Sender<()>,
}

#[derive(Default)]
struct State {
    tokens: HashMap<Key, String>,
    /// Runs someone waits for.
    runs: HashMap<u64, Run>,
    /// The tasks of all processes, also of cancelled runs still ending.
    processes: HashMap<u64, JoinHandle<()>>,
    next_id: u64,
    closing: bool,
    /// A connection can have several: Test may approve a draft of it.
    approved: HashSet<Key>,
    // Only saved commands follow filesystem changes. Test may use a draft.
    saved: HashSet<Key>,
}

/// The tokens in memory and the commands running for new ones.
#[derive(Default)]
pub struct Tokens {
    state: Mutex<State>,
    sink: Mutex<Option<EventSink>>,
}

impl Tokens {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where events go from now on.
    pub fn set_sink(&self, sink: EventSink) {
        *self.sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink);
    }

    fn emit(&self, event: PasswordCommandEvent) {
        let sink = self
            .sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(sink) = sink {
            sink(event);
        }
    }

    /// The token in memory.
    #[must_use]
    pub fn known(&self, key: &Key) -> Option<String> {
        self.state().tokens.get(key).cloned()
    }

    /// Drops `rejected`, unless a newer token replaced it.
    fn forget(&self, key: &Key, rejected: &str) {
        let mut state = self.state();
        if state.tokens.get(key).is_some_and(|token| token == rejected) {
            state.tokens.remove(key);
        }
    }

    /// Running commands (for a frontend that loaded after they started),
    /// oldest first.
    #[must_use]
    pub fn running(&self) -> Vec<PasswordCommand> {
        let mut running: Vec<_> = self
            .state()
            .runs
            .values()
            .map(|run| run.shown.clone())
            .collect();
        running.sort_by_key(|run| run.run_id);
        running
    }

    /// The token in memory unless it is `rejected`, else the output of the
    /// command: of the run already on its way, or of a new one.
    async fn fetch(
        self: &Arc<Self>,
        key: &Key,
        label: &str,
        launch: &Launch,
        rejected: Option<&str>,
    ) -> Result<String, String> {
        let (answer, answered) = oneshot::channel();
        let started = {
            let mut state = self.state();
            if state.closing {
                return Err(CANCELLED.into());
            }
            match state.tokens.get(key) {
                Some(token) if Some(token.as_str()) != rejected => return Ok(token.clone()),
                _ => state.tokens.remove(key),
            };
            if let Some(run) = state.runs.values_mut().find(|run| run.key == *key) {
                run.waiters.push(answer);
                None
            } else {
                state.next_id += 1;
                let (cancel, cancelled) = oneshot::channel();
                let shown = PasswordCommand {
                    run_id: state.next_id,
                    label: label.to_owned(),
                    server: key.server.clone(),
                    ssl_mode: key.ssl_mode,
                    directory: key.directory.display().to_string(),
                    needs_approval: !state.approved.contains(key),
                    command: key.command.clone(),
                };
                let mut run = Run {
                    key: key.clone(),
                    shown: shown.clone(),
                    waiters: vec![answer],
                    cancel,
                    approval: None,
                };
                let (allow, allowed) = oneshot::channel();
                if shown.needs_approval {
                    run.approval = Some(allow);
                } else {
                    let _ = allow.send(());
                }
                let run_id = shown.run_id;
                state.runs.insert(run_id, run);
                // Register the task before releasing the lock so shutdown always
                // sees both the run and its task, even during event delivery.
                let tokens = Arc::clone(self);
                let (command, launch) = (key.command.clone(), launch.clone());
                let process = tokio::spawn(async move {
                    if allowed.await.is_ok() {
                        let result = password_command::run(&command, &launch, cancelled).await;
                        tokens.finish(run_id, &result);
                    }
                    tokens.state().processes.remove(&run_id);
                });
                state.processes.insert(run_id, process);
                Some(shown)
            }
        };
        if let Some(shown) = started {
            self.emit(PasswordCommandEvent::Started(shown));
        }
        answered.await.unwrap_or_else(|_| Err(CANCELLED.into()))
    }

    /// Authorizes only the command the backend showed for this pending run.
    pub fn approve(&self, run_id: u64) {
        let shown = {
            let mut state = self.state();
            if state.closing {
                return;
            }
            let Some(run) = state.runs.get_mut(&run_id) else {
                return;
            };
            let Some(allow) = run.approval.take() else {
                return;
            };
            run.shown.needs_approval = false;
            let shown = run.shown.clone();
            let key = run.key.clone();
            state.approved.insert(key);
            let _ = allow.send(());
            shown
        };
        self.emit(PasswordCommandEvent::Started(shown));
    }

    /// Ends a run: keeps its token and answers everyone waiting. A run that
    /// was cancelled is gone already, and its token not wanted.
    fn finish(&self, run_id: u64, result: &Result<String, String>) {
        let run = {
            let mut state = self.state();
            let Some(run) = state.runs.remove(&run_id) else {
                return;
            };
            if let Ok(token) = result {
                state.tokens.insert(run.key.clone(), token.clone());
            }
            run
        };
        self.emit(PasswordCommandEvent::Finished { run_id });
        for waiter in run.waiters {
            let _ = waiter.send(result.clone());
        }
    }

    /// Cancels a run: ends its process and fails everyone waiting. Unknown
    /// (finished) runs are ignored.
    pub fn cancel(&self, run_id: u64) {
        let Some(run) = self.state().runs.remove(&run_id) else {
            return;
        };
        let _ = run.cancel.send(());
        self.emit(PasswordCommandEvent::Finished { run_id });
        for waiter in run.waiters {
            let _ = waiter.send(Err(CANCELLED.into()));
        }
    }

    fn cancel_where(&self, matches: impl Fn(&Key) -> bool) {
        let ids: Vec<u64> = self
            .state()
            .runs
            .iter()
            .filter(|(_, run)| matches(&run.key))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.cancel(id);
        }
    }

    /// The connection changed to `current` (`None`: deleted, or another
    /// password source): drops its other tokens and cancels their runs.
    pub fn retain(&self, connection: &ConnectionId, current: Option<&Key>) {
        self.discard(|key| key.connection == *connection && Some(key) != current);
        if let Some(key) = current {
            self.track(key);
        }
    }

    /// Remember a saved command even after its session disconnects.
    pub fn track(&self, key: &Key) {
        self.state().saved.insert(key.clone());
    }

    /// Revoke removed or replaced commands. Read files outside the state lock.
    pub fn reconcile(&self, current: impl Fn(&Key) -> bool) {
        let mut removed = self.state().saved.clone();
        removed.retain(|key| !current(key));
        if !removed.is_empty() {
            self.discard(|key| removed.contains(key));
        }
    }

    fn discard(&self, obsolete: impl Fn(&Key) -> bool) {
        self.cancel_where(&obsolete);
        let mut state = self.state();
        state.saved.retain(|key| !obsolete(key));
        state.tokens.retain(|key, _| !obsolete(key));
        state.approved.retain(|key| !obsolete(key));
    }

    /// Cancels all runs and waits until their processes ended (the app exits).
    pub async fn shut_down(&self) {
        self.state().closing = true;
        self.cancel_where(|_| true);
        let processes: Vec<_> = self.state().processes.drain().map(|(_, p)| p).collect();
        for process in processes {
            let _ = process.await;
        }
    }
}

/// The tokens of one connection, for its sessions.
pub struct ConnectionTokens {
    pub tokens: Arc<Tokens>,
    pub key: Key,
    /// The connection's name for users.
    pub label: String,
    pub launch: Launch,
}

impl TokenSource for ConnectionTokens {
    fn known(&self) -> Option<String> {
        self.tokens.known(&self.key)
    }

    fn fetch(&self, rejected: Option<String>) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move {
            self.tokens
                .fetch(&self.key, &self.label, &self.launch, rejected.as_deref())
                .await
        })
    }

    fn forget(&self, rejected: &str) {
        self.tokens.forget(&self.key, rejected);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    /// A source whose command runs `script` in `dir`.
    fn source(tokens: &Arc<Tokens>, dir: &Path, id: &str, script: &str) -> Arc<ConnectionTokens> {
        Arc::new(ConnectionTokens {
            tokens: Arc::clone(tokens),
            key: Key {
                connection: ConnectionId::new(id).unwrap(),
                server: "u@h:1".into(),
                ssl_mode: SslMode::Require,
                directory: dir.to_owned(),
                command: ["sh", "-c", script].map(str::to_owned).to_vec(),
            },
            label: id.into(),
            launch: Launch::new(None, dir, dir.to_path_buf()),
        })
    }

    /// Counts its runs in the file `runs` and prints `t<count>`, once `go` exists.
    const COUNTING: &str =
        "until [ -e go ]; do sleep 0.01; done; echo >> runs; echo t$(($(wc -l < runs)))";

    fn fetching(
        source: &Arc<ConnectionTokens>,
        rejected: Option<&str>,
    ) -> JoinHandle<Result<String, String>> {
        let source = Arc::clone(source);
        let rejected = rejected.map(str::to_owned);
        tokio::spawn(async move { source.fetch(rejected).await })
    }

    fn recording(tokens: &Tokens) -> Arc<Mutex<Vec<PasswordCommandEvent>>> {
        let seen: Arc<Mutex<Vec<PasswordCommandEvent>>> = Arc::default();
        let sink = Arc::clone(&seen);
        tokens.set_sink(Arc::new(move |event| sink.lock().unwrap().push(event)));
        seen
    }

    async fn waiting(tokens: &Tokens, waiters: usize) {
        while tokens
            .state()
            .runs
            .values()
            .map(|run| run.waiters.len())
            .sum::<usize>()
            != waiters
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    #[tokio::test]
    async fn waiting_actions_share_a_run_and_its_token_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(Tokens::default());
        let events = recording(&tokens);
        let pg = source(&tokens, dir.path(), "pg", COUNTING);
        let first = fetching(&pg, None);
        waiting(&tokens, 1).await;
        let second = fetching(&pg, None);
        waiting(&tokens, 2).await;
        assert_eq!(pg.known(), None);
        let running = tokens.running();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].label, "pg");
        assert!(running[0].needs_approval);
        assert!(tokens.state().approved.is_empty());
        tokens.approve(1);
        assert!(!tokens.running()[0].needs_approval);
        // The run goes on when the action that started it is dropped.
        first.abort();
        std::fs::write(dir.path().join("go"), "").unwrap();
        assert_eq!(second.await.unwrap(), Ok("t1".into()));
        assert_eq!(tokens.running(), Vec::new());
        assert_eq!(
            *events.lock().unwrap(),
            [
                PasswordCommandEvent::Started(running[0].clone()),
                PasswordCommandEvent::Started(PasswordCommand {
                    needs_approval: false,
                    ..running[0].clone()
                }),
                PasswordCommandEvent::Finished { run_id: 1 }
            ]
        );
        assert_eq!(pg.known().as_deref(), Some("t1"));
        assert_eq!(pg.fetch(None).await, Ok("t1".into()));
        // Rejected: replaced; whoever had the old one rejected later gets that.
        assert_eq!(pg.fetch(Some("t1".into())).await, Ok("t2".into()));
        assert_eq!(pg.fetch(Some("t1".into())).await, Ok("t2".into()));
        pg.forget("t1");
        assert_eq!(pg.known().as_deref(), Some("t2"));
        pg.forget("t2");
        assert_eq!(pg.known(), None);
    }

    #[tokio::test]
    async fn failures_reach_everyone_and_are_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(Tokens::default());
        let pg = source(&tokens, dir.path(), "pg", "echo no >&2; exit 1");
        let action = fetching(&pg, None);
        waiting(&tokens, 1).await;
        tokens.approve(1);
        assert!(action.await.unwrap().unwrap_err().ends_with(": no"));
        assert!(pg.fetch(None).await.unwrap_err().ends_with(": no"));
        assert_eq!(tokens.state().next_id, 2);
        assert_eq!(pg.known(), None);
    }

    #[tokio::test]
    async fn cancelling_fails_the_waiting_actions() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(Tokens::default());
        let events = recording(&tokens);
        let pg = source(&tokens, dir.path(), "pg", "touch started; sleep 60");
        let waiting_action = fetching(&pg, None);
        waiting(&tokens, 1).await;
        tokens.cancel(1);
        tokens.approve(1); // Late approval cannot start a cancelled command.
        tokens.cancel(1); // Already gone.
        assert_eq!(waiting_action.await.unwrap(), Err(CANCELLED.into()));
        assert_eq!(events.lock().unwrap().len(), 2);
        assert!(!dir.path().join("started").exists());
        // Exiting waits for the processes.
        let waiting_action = fetching(&pg, None);
        waiting(&tokens, 1).await;
        tokens.approve(2);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !dir.path().join("started").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        tokens.shut_down().await;
        assert_eq!(pg.fetch(None).await, Err(CANCELLED.into()));
        assert_eq!(waiting_action.await.unwrap(), Err(CANCELLED.into()));
        assert!(tokens.state().processes.is_empty());
    }

    #[tokio::test]
    async fn a_changed_connection_drops_its_other_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(Tokens::default());
        let old = source(&tokens, dir.path(), "pg", "echo old");
        let new = source(&tokens, dir.path(), "pg", "echo new");
        let other = source(&tokens, dir.path(), "other", "echo old");
        let slow = source(&tokens, dir.path(), "pg", "sleep 60");
        for source in [&old, &new, &other] {
            let action = fetching(source, None);
            waiting(&tokens, 1).await;
            let run = tokens.running().pop().unwrap();
            assert!(run.needs_approval);
            tokens.approve(run.run_id);
            action.await.unwrap().unwrap();
        }
        let waiting_action = fetching(&slow, None);
        waiting(&tokens, 1).await;
        let pg = ConnectionId::new("pg").unwrap();
        tokens.retain(&pg, Some(&new.key));
        assert_eq!(waiting_action.await.unwrap(), Err(CANCELLED.into()));
        assert_eq!(old.known(), None);
        assert_eq!(new.known().as_deref(), Some("new"));
        tokens.retain(&pg, None);
        assert_eq!(new.known(), None);
        assert_eq!(other.known().as_deref(), Some("old"));
    }

    #[tokio::test]
    async fn approving_a_draft_keeps_the_approval_of_the_saved_command() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(Tokens::default());
        let saved = source(&tokens, dir.path(), "pg", "echo saved");
        let draft = source(&tokens, dir.path(), "pg", "echo draft");
        for source in [&saved, &draft] {
            let action = fetching(source, None);
            waiting(&tokens, 1).await;
            let run = tokens.running().pop().unwrap();
            assert!(run.needs_approval);
            tokens.approve(run.run_id);
            action.await.unwrap().unwrap();
        }
        // A renewal runs without waiting for another approval.
        let renewed = saved.fetch(Some("saved".into()));
        let renewed = tokio::time::timeout(Duration::from_secs(10), renewed).await;
        assert_eq!(renewed.unwrap(), Ok("saved".into()));
    }

    #[tokio::test]
    async fn another_tls_mode_needs_its_own_approval_and_token() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = Arc::new(Tokens::default());
        let secure = source(&tokens, dir.path(), "pg", "echo token");
        let action = fetching(&secure, None);
        waiting(&tokens, 1).await;
        tokens.approve(1);
        action.await.unwrap().unwrap();
        let plain = Arc::new(ConnectionTokens {
            tokens: Arc::clone(&tokens),
            key: Key {
                ssl_mode: SslMode::Disable,
                ..secure.key.clone()
            },
            label: secure.label.clone(),
            launch: secure.launch.clone(),
        });
        assert_eq!(plain.known(), None);
        let action = fetching(&plain, None);
        waiting(&tokens, 1).await;
        let run = tokens.running().pop().unwrap();
        assert!(run.needs_approval);
        assert_eq!(run.ssl_mode, SslMode::Disable);
        tokens.cancel(run.run_id);
        assert_eq!(action.await.unwrap(), Err(CANCELLED.into()));
    }

    #[test]
    fn events_serialize_for_the_frontend() {
        let started = PasswordCommandEvent::Started(PasswordCommand {
            run_id: 1,
            label: "PG".into(),
            directory: "/pg".into(),
            server: "u@h:1".into(),
            ssl_mode: SslMode::Require,
            needs_approval: true,
            command: vec!["aws".into(), "x".into()],
        });
        assert_eq!(
            serde_json::to_value(started).unwrap(),
            serde_json::json!({
                "server":"u@h:1", "sslMode":"require", "directory":"/pg", "needsApproval":true,
                "state": "started", "runId": 1, "label": "PG", "command": ["aws", "x"]
            })
        );
        assert_eq!(
            serde_json::to_value(PasswordCommandEvent::Finished { run_id: 1 }).unwrap(),
            serde_json::json!({ "state": "finished", "runId": 1 })
        );
    }
}

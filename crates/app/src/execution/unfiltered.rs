//! `UPDATE` and `DELETE` without `WHERE` (decision record 0056): what the user
//! confirmed for a connection, and for how long.

use super::{Execution, lock};
use querymoon_db::config::{ConnectionId, UnfilteredWrites};
use querymoon_lsp::execute::{RunRequest, WriteCheck};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Mutex;

/// Why a confirmed run does not start.
const CHANGED: &str = "the connection changed while asking; nothing was run";

#[derive(Default)]
struct Entry {
    /// How many of the connection's sessions have ended.
    ended: u64,
    /// The target the user does not want to be asked about again.
    remembered: Option<u64>,
}

/// "Remember for this session" per connection.
#[derive(Default)]
pub(super) struct Confirmations(Mutex<HashMap<ConnectionId, Entry>>);

impl Confirmations {
    /// The connection's session ended: the next one asks again.
    pub(super) fn session_ended(&self, connection: &ConnectionId) {
        let mut entries = lock(&self.0);
        let entry = entries.entry(connection.clone()).or_default();
        entry.ended += 1;
        entry.remembered = None;
    }
}

impl Execution {
    /// Identifies what a connection points at: differs once its session ended,
    /// or its config or active database changed.
    fn write_target(&self, connection: &ConnectionId) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.sessions.target(connection).hash(&mut hasher);
        lock(&self.unfiltered.0)
            .get(connection)
            .map_or(0, |entry| entry.ended)
            .hash(&mut hasher);
        hasher.finish()
    }

    pub(super) fn check_writes(&self, connection: &ConnectionId) -> Result<WriteCheck, String> {
        let setting = self.sessions.unfiltered_writes(connection)?;
        let target = self.write_target(connection);
        let remembered = lock(&self.unfiltered.0)
            .get(connection)
            .is_some_and(|entry| entry.remembered == Some(target));
        Ok(WriteCheck {
            setting: if remembered && setting == UnfilteredWrites::Ask {
                UnfilteredWrites::Allow
            } else {
                setting
            },
            label: self.sessions.label(connection),
            target,
        })
    }

    /// Checks that a confirmed run still goes where the user was told, and
    /// remembers the confirmation. Called once the session is connected, so
    /// that there is a session to remember it for.
    pub(super) fn accept_confirmation(&self, request: &RunRequest) -> Result<(), String> {
        let Some(confirmed) = request.confirmed else {
            return Ok(());
        };
        let connection = &request.connection;
        if confirmed.target != self.write_target(connection) {
            return Err(format!("{}: {CHANGED}", self.sessions.label(connection)));
        }
        if confirmed.remember {
            lock(&self.unfiltered.0)
                .entry(connection.clone())
                .or_default()
                .remembered = Some(confirmed.target);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connections::Connections;
    use querymoon_db::secrets::MemorySecrets;
    use querymoon_db::store::Store;
    use querymoon_lsp::execute::{Confirmed, Executor, RunOutcome};
    use std::path::Path;
    use std::sync::Arc;

    const SQLITE: &str = "engine = \"sqlite\"\npath = \"x.db\"\n";

    struct Fixture {
        dir: tempfile::TempDir,
        connections: Arc<Connections>,
        execution: Arc<Execution>,
    }

    fn id(s: &str) -> ConnectionId {
        ConnectionId::new(s).unwrap()
    }

    fn write_config(dir: &Path, connection: &str, toml: &str) {
        let dir = dir.join("connections").join(connection);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("connection.toml"), toml).unwrap();
    }

    /// SQLite connections `a` and `b`, wired up like the app does.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        for connection in ["a", "b"] {
            write_config(dir.path(), connection, SQLITE);
            rusqlite::Connection::open(
                dir.path().join("connections").join(connection).join("x.db"),
            )
            .unwrap()
            .execute_batch("create table t (a integer); insert into t values (1), (2);")
            .unwrap();
        }
        let connections = Arc::new(Connections::new(
            Store::new(dir.path()),
            dir.path().to_path_buf(),
            Arc::new(MemorySecrets::default()),
            Arc::new(|_| None),
        ));
        let execution = Execution::new(connections.clone(), Arc::new(|_| {}), 10, None).shared();
        let ended = Arc::downgrade(&execution);
        connections.on_closed(move |id| {
            if let Some(execution) = ended.upgrade() {
                execution.connection_closed(id);
            }
        });
        Fixture {
            dir,
            connections,
            execution,
        }
    }

    impl Fixture {
        fn setting(&self, connection: &str) -> UnfilteredWrites {
            self.execution.write_check(&id(connection)).unwrap().setting
        }

        async fn run(&self, connection: &str, target: u64, remember: bool) -> RunOutcome {
            let request = RunRequest {
                explain: None,
                uri: "file:///q.sql".into(),
                path: None,
                connection: id(connection),
                statements: vec!["update t set a = a + 1".into()],
                originals: vec![],
                confirmed: Some(Confirmed { target, remember }),
            };
            let (progress, _started) = tokio::sync::mpsc::unbounded_channel();
            self.execution.run(request, progress).await
        }

        /// Confirms a run as asked now.
        async fn confirm(&self, connection: &str, remember: bool) {
            let target = self.execution.write_check(&id(connection)).unwrap().target;
            let outcome = self.run(connection, target, remember).await;
            assert_eq!(outcome, RunOutcome::Completed);
        }

        fn first_value(&self) -> i64 {
            rusqlite::Connection::open(self.dir.path().join("connections/a/x.db"))
                .unwrap()
                .query_row("select min(a) from t", [], |row| row.get(0))
                .unwrap()
        }
    }

    #[tokio::test]
    async fn remembers_per_connection_until_its_session_ends() {
        let f = fixture();
        f.confirm("a", false).await;
        assert_eq!(f.setting("a"), UnfilteredWrites::Ask, "not remembered");
        f.confirm("a", true).await;
        assert_eq!(f.setting("a"), UnfilteredWrites::Allow);
        assert_eq!(f.setting("b"), UnfilteredWrites::Ask, "only this one");
        f.connections.disconnect("a").await.unwrap();
        assert_eq!(f.setting("a"), UnfilteredWrites::Ask, "disconnected");

        f.confirm("a", true).await;
        write_config(f.dir.path(), "a", &format!("name = \"A\"\n{SQLITE}"));
        assert_eq!(f.setting("a"), UnfilteredWrites::Ask, "config changed");
    }

    #[tokio::test]
    async fn a_connection_that_changed_while_asking_does_not_run() {
        let f = fixture();
        let asked = f.execution.write_check(&id("a")).unwrap();
        write_config(f.dir.path(), "a", &format!("name = \"A\"\n{SQLITE}"));
        let outcome = f.run("a", asked.target, true).await;
        assert_eq!(outcome, RunOutcome::Rejected(format!("A: {CHANGED}")));
        assert_eq!(f.setting("a"), UnfilteredWrites::Ask);

        let asked = f.execution.write_check(&id("a")).unwrap();
        f.connections.disconnect("a").await.unwrap();
        let outcome = f.run("a", asked.target, false).await;
        assert!(matches!(outcome, RunOutcome::Rejected(_)), "{outcome:?}");
        assert_eq!(f.first_value(), 1, "nothing ran");
    }

    #[tokio::test]
    async fn the_setting_comes_from_the_connection() {
        let f = fixture();
        for (value, setting) in [
            ("allow", UnfilteredWrites::Allow),
            ("refuse", UnfilteredWrites::Refuse),
        ] {
            write_config(
                f.dir.path(),
                "a",
                &format!("unfiltered_writes = \"{value}\"\n{SQLITE}"),
            );
            assert_eq!(f.setting("a"), setting);
        }
        assert!(f.execution.write_check(&id("missing")).is_err());
    }
}

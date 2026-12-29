//! Private, best-effort SQL history. Only execution metadata crosses into storage.
use crate::config::HistoryConfig;
use querymoon_db::config::ConnectionId;
use querymoon_lsp::execute::{HistoryAction, HistoryEntry};
use rusqlite::{Connection, params};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct History {
    path: PathBuf,
    workspace: PathBuf,
    limit: u32,
}

type StorageResult<T> = Result<T, Box<dyn std::error::Error>>;

impl History {
    pub fn new(state: &Path, workspace: &Path, config: &HistoryConfig) -> Option<Self> {
        config.enabled.then(|| Self {
            path: state.join("history.sqlite"),
            workspace: workspace
                .canonicalize()
                .unwrap_or_else(|_| workspace.to_owned()),
            limit: config.max_entries.get(),
        })
    }

    fn open(&self) -> StorageResult<Connection> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(self.path.parent().unwrap())?;
        // Closing a non-SQLite descriptor releases this process's SQLite locks.
        // Only open a new file, and close it before another worker can use it.
        {
            static CREATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = CREATE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&self.path)
            {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        let mut db =
            Connection::open_with_flags(&self.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(Duration::from_millis(100))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS history (
            id INTEGER PRIMARY KEY, workspace BLOB NOT NULL, connection TEXT NOT NULL,
            sql TEXT NOT NULL, timestamp INTEGER NOT NULL, duration INTEGER NOT NULL,
            outcome TEXT NOT NULL, rows INTEGER, source TEXT, database TEXT
        );
        CREATE INDEX IF NOT EXISTS recent ON history(workspace, connection, id);",
        )?;
        normalize_line_endings(&mut db)?;
        Ok(db)
    }

    async fn access<T: Send + 'static>(
        &self,
        id: ConnectionId,
        operation: impl FnOnce(&mut Connection, &[u8], &str) -> StorageResult<T> + Send + 'static,
    ) -> Result<T, String> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            store
                .open()
                .and_then(|mut db| {
                    operation(
                        &mut db,
                        store.workspace.as_os_str().as_encoded_bytes(),
                        id.as_str(),
                    )
                })
                .map_err(|e| format!("Cannot access query history: {e}"))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub async fn record(&self, id: ConnectionId, entry: HistoryEntry) {
        let limit = self.limit;
        let result = self
            .access(id, move |db, workspace, connection| {
                let tx = db.transaction()?;
                tx.execute(
                    "INSERT INTO history
                 (workspace, connection, sql, timestamp, duration, outcome, rows, source, database)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        workspace,
                        connection,
                        entry.sql,
                        entry.timestamp,
                        entry.duration,
                        entry.outcome,
                        entry.rows,
                        entry.source,
                        entry.database
                    ],
                )?;
                tx.execute(
                    "DELETE FROM history WHERE workspace = ?1 AND connection = ?2 AND id <=
                 (SELECT id FROM history WHERE workspace = ?1 AND connection = ?2
                  ORDER BY id DESC LIMIT 1 OFFSET ?3)",
                    params![workspace, connection, limit],
                )?;
                tx.commit()?;
                Ok(())
            })
            .await;
        if let Err(error) = result {
            tracing::warn!(sensitive = %error, "cannot record query history");
        }
    }

    pub async fn query(
        &self,
        id: ConnectionId,
        action: HistoryAction,
    ) -> Result<Vec<HistoryEntry>, String> {
        self.access(id, move |db, workspace, connection| {
            let scope = params![workspace, connection];
            // SQLite takes bare columns from the row containing the unique MAX(id).
            let sql = match action {
                HistoryAction::Clear => {
                    db.execute("DELETE FROM history WHERE workspace = ? AND connection = ?", scope)?;
                    return Ok(vec![]);
                }
                HistoryAction::List => {
                    "SELECT sql, timestamp, duration, outcome, rows, source, database, count(*), max(id)
                     FROM history WHERE workspace = ? AND connection = ?
                     GROUP BY sql ORDER BY max(id) DESC"
                }
                HistoryAction::All => {
                    "SELECT sql, timestamp, duration, outcome, rows, source, database, 1
                     FROM history WHERE workspace = ? AND connection = ? ORDER BY id DESC"
                }
            };
            let mut statement = db.prepare(sql)?;
            let entries = statement.query_map(scope, |row| {
                Ok(HistoryEntry {
                    sql: row.get(0)?,
                    timestamp: row.get(1)?,
                    duration: row.get(2)?,
                    outcome: row.get(3)?,
                    rows: row.get(4)?,
                    source: row.get(5)?,
                    database: row.get(6)?,
                    count: row.get(7)?,
                })
            })?;
            Ok(entries.collect::<rusqlite::Result<_>>()?)
        }).await
    }
}

/// Entries recorded before #265 can have `\r\n` line endings. Changed only once:
/// in later entries a `\r` before a `\n` belongs to the SQL, as it does in old
/// ones with a bare `\n`, which cannot come from a `fileformat=dos` buffer.
fn normalize_line_endings(db: &mut Connection) -> rusqlite::Result<()> {
    let done = |db: &Connection| {
        db.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .map(|version| version >= 1)
    };
    if done(db)? {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // Another process may have done it while this one waited for the lock.
    if !done(&tx)? {
        tx.execute_batch(
            "UPDATE history SET sql = replace(sql, char(13, 10), char(10))
             WHERE instr(sql, char(13, 10))
             AND NOT instr(replace(sql, char(13, 10), ''), char(10));
             PRAGMA user_version = 1;",
        )?;
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;

    #[test]
    fn opening_history_preserves_another_workers_write_lock() {
        const PROBE: &str = "QUERYMOON_TEST_HISTORY_LOCK_PROBE";
        if let Some(path) = std::env::var_os(PROBE) {
            let db = Connection::open(path).unwrap();
            db.busy_timeout(Duration::ZERO).unwrap();
            let error = db.execute_batch("BEGIN IMMEDIATE").unwrap_err();
            assert_eq!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy)
            );
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let store = History::new(dir.path(), dir.path(), &HistoryConfig::default()).unwrap();
        let writer = store.open().unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let _reader = store.open().unwrap();

        // POSIX locks are process-wide, so probe from a separate test process.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(PROBE, &store.path)
            .status()
            .unwrap();
        assert!(status.success());
        writer.execute_batch("COMMIT").unwrap();
    }

    #[tokio::test]
    async fn old_line_endings_are_normalized_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = History::new(dir.path(), dir.path(), &HistoryConfig::default()).unwrap();
        let id = ConnectionId::new("db").unwrap();
        let record = |sql: &str| {
            let entry = HistoryEntry {
                sql: sql.into(),
                timestamp: 1,
                duration: 1,
                outcome: "ok".into(),
                rows: None,
                source: None,
                database: None,
                count: 1,
            };
            store.record(id.clone(), entry)
        };
        let list = async || {
            let entries = store.query(id.clone(), HistoryAction::List).await.unwrap();
            let entries = entries.into_iter().map(|e| (e.sql, e.count));
            entries.collect::<Vec<_>>()
        };
        let unix = "select 'a\r\nb'\n  as unix;";
        record(unix).await;
        record("select 'a\r\r\nb\rc';\r\n-- end").await;
        // As an older version left it.
        let db = store.open().unwrap();
        db.pragma_update(None, "user_version", 0).unwrap();
        drop(db);

        let sql = "select 'a\r\nb\rc';\n-- end";
        assert_eq!(list().await, [(sql.to_owned(), 1), (unix.to_owned(), 1)]);
        // The same SQL recorded now is the same entry, and keeps its \r.
        record(sql).await;
        assert_eq!(list().await, [(sql.to_owned(), 2), (unix.to_owned(), 1)]);
    }

    #[tokio::test]
    async fn retention_grouping_and_clear_are_local_to_a_connection_and_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let config = parse("[history]\nmax_entries=3\n[keymaps]\nhistory='<F8>'").unwrap();
        assert!(
            config
                .keymaps
                .enabled()
                .contains(&("history".into(), "<F8>".into()))
        );
        assert!(parse("[history]\nmax_entries=0").is_err());
        let disabled = parse("[history]\nenabled=false").unwrap();
        assert!(History::new(state, state, &disabled.history).is_none());
        let store = History::new(state, state, &config.history).unwrap();
        let other = History::new(state, &state.join("other"), &config.history).unwrap();
        let db = ConnectionId::new("one").unwrap();
        let second = ConnectionId::new("two").unwrap();
        let entry = |sql: &str, timestamp| HistoryEntry {
            sql: sql.into(),
            timestamp,
            duration: 12,
            outcome: "ok".into(),
            rows: None,
            source: None,
            database: Some("demo".into()),
            count: 1,
        };
        other.record(db.clone(), entry("other", 1)).await;
        store.record(second.clone(), entry("second", 2)).await;
        for (i, sql) in [(1, "old"), (2, "a"), (3, "b"), (4, "a")] {
            store.record(db.clone(), entry(sql, i)).await;
        }
        let list = store.query(db.clone(), HistoryAction::List).await.unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(
            (list[0].sql.as_str(), list[0].timestamp, list[0].count),
            ("a", 4, 2)
        );
        assert_eq!(list[0].database.as_deref(), Some("demo"));
        assert_eq!(
            store
                .query(db.clone(), HistoryAction::All)
                .await
                .unwrap()
                .len(),
            3
        );
        store.query(db.clone(), HistoryAction::Clear).await.unwrap();
        assert!(
            store
                .query(db.clone(), HistoryAction::All)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            other.query(db, HistoryAction::List).await.unwrap()[0].sql,
            "other"
        );
        assert_eq!(
            store.query(second, HistoryAction::List).await.unwrap()[0].sql,
            "second"
        );
    }
}

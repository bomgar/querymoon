//! Exporting a statement's result to a file: the statement runs again on a session
//! of its own and its rows stream page by page into the file, so results of any
//! size work and nothing is rendered. Callers only export read-only statements
//! (`split::read_only`); the session is made read-only as well.

use crate::execution::Sessions;
use querymoon_db::config::ConnectionId;
use querymoon_db::driver::{Canceller, CellValues, MAX_PAGE_SIZE, Outcome};
use querymoon_db::export::{Format, RowWriter};
use querymoon_db::split::Dialect;
use serde::Serialize;
use std::collections::HashMap;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;
use tempfile::NamedTempFile;

/// What to export where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    pub connection: ConnectionId,
    pub sql: String,
    pub format: Format,
    pub header: bool,
    pub path: PathBuf,
}

/// A finished export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ExportSummary {
    pub rows: u64,
    pub elapsed_ms: u64,
    pub path: String,
}

struct Running {
    cancelled: Arc<AtomicBool>,
    canceller: Option<Canceller>,
    /// Held while the export is being cancelled, which may include a login for
    /// a new token. The session stays open meanwhile: its query can still be
    /// stopped, and its connection ID cannot belong to another one.
    stopping: Arc<tokio::sync::Mutex<()>>,
}

/// Runs exports; each can be cancelled by its id.
pub struct Exports {
    sessions: Arc<dyn Sessions>,
    running: Mutex<HashMap<u64, Running>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Makes a session refuse to change data.
fn read_only_guard(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Postgres => "set default_transaction_read_only = on",
        Dialect::Mysql => "set session transaction read only",
        Dialect::Sqlite => "pragma query_only = on",
    }
}

/// A file name suggested in the save dialog, e.g. `orders.csv`.
#[must_use]
pub fn suggested_name(stem: &str, format: Format) -> String {
    let stem: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = if stem.is_empty() {
        "result".to_owned()
    } else {
        stem
    };
    format!("{stem}.{}", format.extension())
}

impl Exports {
    #[must_use]
    pub fn new(sessions: Arc<dyn Sessions>) -> Self {
        Self {
            sessions,
            running: Mutex::default(),
        }
    }

    /// Cancels an export (no-op if it is not running).
    pub async fn cancel(&self, id: u64) {
        let canceller = lock(&self.running).get(&id).and_then(|r| {
            r.cancelled.store(true, Ordering::SeqCst);
            let canceller = r.canceller.clone()?;
            // Taken under the same lock as the canceller, so the export cannot
            // close its session in between. Taken already: being cancelled.
            let stopping = Arc::clone(&r.stopping).try_lock_owned().ok()?;
            Some((canceller, Arc::clone(&r.cancelled), stopping))
        });
        if let Some((canceller, flag, _stopping)) = canceller
            && !canceller.cancel().await
            && canceller.renew_token().await.is_ok()
            && self.still_running(id, &flag)
        {
            canceller.cancel().await;
        }
    }

    // Browser login may outlast the export, even allowing its ID to be reused.
    fn still_running(&self, id: u64, flag: &Arc<AtomicBool>) -> bool {
        lock(&self.running)
            .get(&id)
            .is_some_and(|run| run.canceller.is_some() && Arc::ptr_eq(&run.cancelled, flag))
    }

    /// Exports `request`; `progress` gets the number of rows written so far.
    ///
    /// # Errors
    ///
    /// Connecting, running, writing failed, the statement returns no rows, or the
    /// export was cancelled. No file is left behind then.
    pub async fn export(
        &self,
        id: u64,
        request: &ExportRequest,
        progress: impl Fn(u64) + Send,
    ) -> Result<ExportSummary, String> {
        let cancelled = Arc::new(AtomicBool::new(false));
        lock(&self.running).insert(
            id,
            Running {
                cancelled: Arc::clone(&cancelled),
                canceller: None,
                stopping: Arc::default(),
            },
        );
        let started = Instant::now();
        let result = self.run(id, request, &cancelled, progress).await;
        lock(&self.running).remove(&id);
        // Cancellation can arrive while the final page is being written.
        if cancelled.load(Ordering::SeqCst) {
            return Err("Export cancelled".to_owned());
        }
        let (file, rows) = result?;
        file.persist(&request.path)
            .map_err(|e| format!("cannot write {}: {}", request.path.display(), e.error))?;
        Ok(ExportSummary {
            rows,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            path: request.path.display().to_string(),
        })
    }

    async fn run(
        &self,
        id: u64,
        request: &ExportRequest,
        cancelled: &AtomicBool,
        progress: impl Fn(u64) + Send,
    ) -> Result<(NamedTempFile, u64), String> {
        let session = self.sessions.separate(&request.connection).await?;
        let outcome = async {
            session.prepare_execution().await.map_err(|e| e.0)?;
            // Only read-only statements are exported; the session refuses writes
            // too, in case the check missed one.
            session
                .execute(read_only_guard(session.dialect()), 1)
                .await
                .map_err(|e| e.message)?;
            if let Some(running) = lock(&self.running).get_mut(&id) {
                running.canceller = Some(session.canceller());
            }
            if cancelled.load(Ordering::SeqCst) {
                return Err("cancelled".to_owned());
            }
            let Outcome::Rows { columns, page } = session
                .execute_with(&request.sql, MAX_PAGE_SIZE, CellValues::Full)
                .await
                .map_err(|e| e.message)?
            else {
                return Err("The statement returns no rows to export".to_owned());
            };
            // Each export owns its staging file, even for the same destination.
            let target = &request.path;
            let file = NamedTempFile::new_in(target.parent().unwrap_or(Path::new(".")))
                .map_err(|e| format!("cannot create {}: {e}", target.display()))?;
            let write_err = |e: std::io::Error| format!("cannot write {}: {e}", target.display());
            let mut writer = RowWriter::new(
                BufWriter::new(&file),
                request.format,
                &columns,
                request.header,
            )
            .map_err(write_err)?;
            let mut rows = page.rows.len() as u64;
            writer.write_rows(&page.rows).map_err(write_err)?;
            progress(rows);
            let mut more = page.more;
            while more {
                if cancelled.load(Ordering::SeqCst) {
                    return Err("cancelled".to_owned());
                }
                let next = session.fetch(MAX_PAGE_SIZE).await.map_err(|e| e.0)?;
                writer.write_rows(&next.rows).map_err(write_err)?;
                rows += next.rows.len() as u64;
                progress(rows);
                more = next.more;
            }
            writer.finish().map_err(write_err)?;
            Ok((file, rows))
        }
        .await;
        let stopping = lock(&self.running).get_mut(&id).map(|running| {
            if outcome.is_ok() {
                // All rows were read: no query is left to stop.
                running.canceller = None;
            }
            Arc::clone(&running.stopping)
        });
        if let Some(stopping) = stopping {
            let _stopped = stopping.lock().await;
            if let Some(running) = lock(&self.running).get_mut(&id) {
                running.canceller = None;
            }
        }
        session.close().await;
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use querymoon_db::driver::{ConnectTarget, Session};
    use querymoon_lsp::execute::BoxFuture;
    use std::time::Duration;
    use tokio::sync::Notify;

    struct SqliteSessions(PathBuf);

    impl Sessions for SqliteSessions {
        fn session<'a>(
            &'a self,
            _: &'a ConnectionId,
        ) -> BoxFuture<'a, Result<Arc<Session>, String>> {
            Box::pin(async { Err("not used".to_owned()) })
        }

        fn separate<'a>(&'a self, id: &'a ConnectionId) -> BoxFuture<'a, Result<Session, String>> {
            Box::pin(async move {
                if id.as_str() == "down" {
                    return Err("connection refused".to_owned());
                }
                Session::connect(&ConnectTarget::Sqlite {
                    path: self.0.clone(),
                })
                .await
                .map_err(|e| e.message)
            })
        }

        fn dialect(&self, _: &ConnectionId) -> Result<Dialect, String> {
            Ok(Dialect::Sqlite)
        }
    }

    fn setup() -> (tempfile::TempDir, Arc<Exports>) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("x.db");
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(
                "create table n (v integer, t text);
                 with recursive s(v) as (select 1 union all select v + 1 from s where v < 25000)
                 insert into n select v, 'row ' || v from s;
                 insert into n values (null, 'a, \"quoted\"\nline');",
            )
            .unwrap();
        (dir, Arc::new(Exports::new(Arc::new(SqliteSessions(db)))))
    }

    fn request(dir: &Path, connection: &str, sql: &str, format: Format) -> ExportRequest {
        ExportRequest {
            connection: ConnectionId::new(connection).unwrap(),
            sql: sql.to_owned(),
            format,
            header: true,
            path: dir.join(format!("out.{}", format.extension())),
        }
    }

    fn seed_files(dir: &Path) {
        std::fs::write(dir.join("out.csv"), "previous").unwrap();
        std::fs::write(dir.join("out.csv.partial"), "unrelated").unwrap();
    }

    fn assert_no_side_effects(dir: &Path) {
        assert_eq!(
            std::fs::read_to_string(dir.join("out.csv.partial")).unwrap(),
            "unrelated"
        );
        // SQLite database, destination and sentinel only.
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 3);
    }

    #[tokio::test]
    async fn streams_all_rows_into_the_file() {
        let (dir, exports) = setup();
        seed_files(dir.path());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        let req = request(
            dir.path(),
            "db",
            "select v, t from n order by v",
            Format::Csv,
        );
        let summary = exports
            .export(1, &req, move |n| record.lock().unwrap().push(n))
            .await
            .unwrap();
        assert_eq!(summary.rows, 25_001);
        // Progress per page of 10 000 rows.
        assert_eq!(*seen.lock().unwrap(), [10_000, 20_000, 25_001]);
        let text = std::fs::read_to_string(&req.path).unwrap();
        assert!(
            text.starts_with("v,t\r\n,\"a, \"\"quoted\"\"\nline\"\r\n1,row 1\r\n"),
            "{}",
            &text[..60]
        );
        assert!(text.ends_with("25000,row 25000\r\n"));
        assert_no_side_effects(dir.path());
        assert_eq!(summary.path, req.path.display().to_string());
    }

    #[tokio::test]
    async fn writes_json_lines_and_tsv_without_header() {
        let (dir, exports) = setup();
        let mut req = request(
            dir.path(),
            "db",
            "select v from n where v <= 2",
            Format::Json,
        );
        exports.export(1, &req, |_| {}).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(&req.path).unwrap(),
            "{\"v\":1}\n{\"v\":2}\n"
        );
        req.format = Format::Tsv;
        req.header = false;
        req.path = dir.path().join("out.tsv");
        exports.export(2, &req, |_| {}).await.unwrap();
        assert_eq!(std::fs::read_to_string(&req.path).unwrap(), "1\n2\n");
    }

    #[tokio::test]
    async fn exports_long_values_in_full() {
        let (dir, exports) = setup();
        let mut req = request(
            dir.path(),
            "db",
            "select printf('%.*c', 20000, 'x'), zeroblob(8000)",
            Format::Tsv,
        );
        req.header = false;
        exports.export(1, &req, |_| {}).await.unwrap();
        let text = std::fs::read_to_string(&req.path).unwrap();
        let expected = format!("{}\t\\x{}\n", "x".repeat(20_000), "00".repeat(8000));
        assert!(text == expected, "exported {} bytes", text.len());
    }

    #[tokio::test]
    async fn failures_preserve_existing_files() {
        let (dir, exports) = setup();
        seed_files(dir.path());
        for (connection, sql, expected) in [
            ("db", "select * frm n", "syntax error"),
            ("db", "pragma query_only = 1", "no rows"),
            ("db", "create table m (x int)", "readonly"),
            (
                "db",
                "insert into n values (1, 'x') returning *",
                "readonly",
            ),
            ("down", "select 1", "connection refused"),
        ] {
            let req = request(dir.path(), connection, sql, Format::Csv);
            let err = exports.export(1, &req, |_| {}).await.unwrap_err();
            assert!(err.contains(expected), "{err}");
            assert_eq!(std::fs::read_to_string(&req.path).unwrap(), "previous");
            assert_no_side_effects(dir.path());
        }
        let mut req = request(dir.path(), "db", "select 1", Format::Csv);
        req.path = dir.path().join("missing-dir/out.csv");
        let err = exports.export(1, &req, |_| {}).await.unwrap_err();
        assert!(err.contains("cannot create"), "{err}");
        // Persist fails after all pages were written if the target is a directory.
        req.path = dir.path().join("folder");
        std::fs::create_dir(&req.path).unwrap();
        let err = exports.export(1, &req, |_| {}).await.unwrap_err();
        assert!(err.contains("cannot write"), "{err}");
        std::fs::remove_dir(&req.path).unwrap();
        assert_no_side_effects(dir.path());
    }

    #[tokio::test]
    async fn cancels_a_running_export() {
        let (dir, exports) = setup();
        seed_files(dir.path());
        let endless =
            "with recursive s(v) as (select 1 union all select v + 1 from s) select v from s";
        let req = request(dir.path(), "db", endless, Format::Csv);
        let started = Arc::new(Notify::new());
        let running = {
            let exports = Arc::clone(&exports);
            let req = req.clone();
            let started = Arc::clone(&started);
            tokio::spawn(async move { exports.export(7, &req, |_| started.notify_one()).await })
        };
        tokio::time::timeout(Duration::from_secs(10), started.notified())
            .await
            .expect("the export did not start writing");
        let original = Arc::clone(&lock(&exports.running)[&7].cancelled);
        assert!(exports.still_running(7, &original));
        exports.cancel(7).await;
        let err = tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, "Export cancelled");
        assert_eq!(std::fs::read_to_string(&req.path).unwrap(), "previous");
        assert_no_side_effects(dir.path());
        // A delayed token renewal must skip both completed and replaced exports.
        assert!(!exports.still_running(7, &original));
        lock(&exports.running).insert(
            7,
            Running {
                cancelled: Arc::default(),
                canceller: Some(Canceller::Sqlite(Arc::default())),
                stopping: Arc::default(),
            },
        );
        assert!(!exports.still_running(7, &original));
        exports.cancel(99).await; // Unknown ids are ignored.
    }

    #[tokio::test]
    async fn the_session_stays_open_while_a_cancel_waits_for_a_token() {
        let (dir, exports) = setup();
        let endless =
            "with recursive s(v) as (select 1 union all select v + 1 from s) select v from s";
        let req = request(dir.path(), "db", endless, Format::Csv);
        let started = Arc::new(Notify::new());
        let running = {
            let exports = Arc::clone(&exports);
            let started = Arc::clone(&started);
            tokio::spawn(async move { exports.export(7, &req, |_| started.notify_one()).await })
        };
        tokio::time::timeout(Duration::from_secs(10), started.notified())
            .await
            .unwrap();
        // What cancel() does while the login for a new token takes its time.
        let (flag, login) = {
            let running = lock(&exports.running);
            let run = &running[&7];
            run.cancelled.store(true, Ordering::SeqCst);
            let login = Arc::clone(&run.stopping).try_lock_owned().unwrap();
            (Arc::clone(&run.cancelled), login)
        };
        exports.cancel(7).await; // Cancelling again does not wait.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!running.is_finished());
        // The kill can be sent again now.
        assert!(exports.still_running(7, &flag));
        drop(login);
        let result = tokio::time::timeout(Duration::from_secs(10), running).await;
        assert_eq!(result.unwrap().unwrap().unwrap_err(), "Export cancelled");
        assert!(!exports.still_running(7, &flag));
    }

    #[tokio::test]
    async fn cancellation_on_the_last_page_prevents_replacement() {
        let (dir, exports) = setup();
        seed_files(dir.path());
        let req = request(dir.path(), "db", "select 1", Format::Csv);
        let err = exports
            .export(7, &req, |rows| {
                assert_eq!(rows, 1);
                // Set the same flag as cancel() at the last progress callback,
                // when there is no further fetch to interrupt.
                lock(&exports.running)[&7]
                    .cancelled
                    .store(true, Ordering::SeqCst);
            })
            .await
            .unwrap_err();
        assert_eq!(err, "Export cancelled");
        assert_eq!(std::fs::read_to_string(&req.path).unwrap(), "previous");
        assert_no_side_effects(dir.path());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn overlapping_exports_publish_only_complete_files() {
        let (dir, exports) = setup();
        let first = request(dir.path(), "db", "select 1 as a from n", Format::Csv);
        let second = request(dir.path(), "db", "select 2 as b", Format::Csv);
        let started = Arc::new(Notify::new());
        let (resume, paused) = std::sync::mpsc::channel();
        let paused = Mutex::new(paused);
        let running = {
            let exports = Arc::clone(&exports);
            let started = Arc::clone(&started);
            tokio::spawn(async move {
                exports
                    .export(1, &first, move |rows| {
                        // Hold the first export between pages while the second finishes.
                        if rows == MAX_PAGE_SIZE as u64 {
                            started.notify_one();
                            lock(&paused).recv_timeout(Duration::from_secs(10)).unwrap();
                        }
                    })
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(10), started.notified())
            .await
            .unwrap();
        exports.export(2, &second, |_| {}).await.unwrap();
        assert_eq!(std::fs::read_to_string(&second.path).unwrap(), "b\r\n2\r\n");
        resume.send(()).unwrap();
        running.await.unwrap().unwrap();
        assert_eq!(
            std::fs::read_to_string(&second.path).unwrap(),
            format!("a\r\n{}", "1\r\n".repeat(25_001))
        );
    }

    #[test]
    fn suggests_file_names() {
        assert_eq!(suggested_name("orders", Format::Csv), "orders.csv");
        assert_eq!(
            suggested_name("my report.sql", Format::Json),
            "my_report_sql.jsonl"
        );
        assert_eq!(suggested_name("", Format::Tsv), "result.tsv");
    }
}

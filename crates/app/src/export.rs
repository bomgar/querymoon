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
}

/// Runs exports; each can be cancelled by its id.
pub struct Exports {
    sessions: Arc<dyn Sessions>,
    running: Mutex<HashMap<u64, Running>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The file written while exporting; renamed to the target when complete.
fn partial(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".partial");
    path.with_file_name(name)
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
            r.canceller.clone()
        });
        if let Some(canceller) = canceller {
            canceller.cancel().await;
        }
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
            },
        );
        let target = partial(&request.path);
        let result = self.run(id, request, &target, &cancelled, progress).await;
        lock(&self.running).remove(&id);
        match result {
            Ok(summary) => {
                std::fs::rename(&target, &request.path).map_err(|e| {
                    let _ = std::fs::remove_file(&target);
                    format!("cannot write {}: {e}", request.path.display())
                })?;
                Ok(summary)
            }
            Err(err) => {
                let _ = std::fs::remove_file(&target);
                if cancelled.load(Ordering::SeqCst) {
                    Err("Export cancelled".to_owned())
                } else {
                    Err(err)
                }
            }
        }
    }

    async fn run(
        &self,
        id: u64,
        request: &ExportRequest,
        target: &Path,
        cancelled: &AtomicBool,
        progress: impl Fn(u64) + Send,
    ) -> Result<ExportSummary, String> {
        let started = Instant::now();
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
            let file = std::fs::File::create(target)
                .map_err(|e| format!("cannot create {}: {e}", target.display()))?;
            let write_err = |e: std::io::Error| format!("cannot write {}: {e}", target.display());
            let mut writer = RowWriter::new(
                BufWriter::new(file),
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
            Ok(rows)
        }
        .await;
        session.close().await;
        let rows = outcome?;
        Ok(ExportSummary {
            rows,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            path: request.path.display().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use querymoon_db::driver::{ConnectTarget, Session};
    use querymoon_lsp::execute::BoxFuture;
    use std::time::Duration;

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

    #[tokio::test]
    async fn streams_all_rows_into_the_file() {
        let (dir, exports) = setup();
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
        assert!(!partial(&req.path).exists());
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
    async fn failures_leave_no_file() {
        let (dir, exports) = setup();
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
            assert!(!req.path.exists());
            assert!(!partial(&req.path).exists());
        }
        let mut req = request(dir.path(), "db", "select 1", Format::Csv);
        req.path = dir.path().join("missing-dir/out.csv");
        let err = exports.export(1, &req, |_| {}).await.unwrap_err();
        assert!(err.contains("cannot create"), "{err}");
    }

    #[tokio::test]
    async fn cancels_a_running_export() {
        let (dir, exports) = setup();
        let endless =
            "with recursive s(v) as (select 1 union all select v + 1 from s) select v from s";
        let req = request(dir.path(), "db", endless, Format::Csv);
        let running = {
            let exports = Arc::clone(&exports);
            let req = req.clone();
            tokio::spawn(async move { exports.export(7, &req, |_| {}).await })
        };
        // Cancel once it is past connecting.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !partial(&req.path).exists() {
            assert!(
                Instant::now() < deadline,
                "the export did not start writing"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        exports.cancel(7).await;
        let err = tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(err, "Export cancelled");
        assert!(!req.path.exists());
        assert!(!partial(&req.path).exists());
        exports.cancel(99).await; // Unknown ids are ignored.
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

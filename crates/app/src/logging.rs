//! Backend logging setup.
//!
//! The log filter is read from the `QUERYMOON_LOG` environment variable using the
//! `tracing_subscriber` directive syntax (e.g. `debug` or `info,querymoon_lib=trace`).
//! An unset or invalid value falls back to [`DEFAULT_FILTER`]; an invalid value is
//! reported once logging is up instead of being silently ignored.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tracing::{Event, Level, Subscriber};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::{
    EnvFilter, Layer,
    fmt::format::{DefaultFields, FormatFields},
    layer::Context,
    prelude::*,
};

/// Environment variable holding the log filter directives.
pub const LOG_ENV: &str = "QUERYMOON_LOG";

/// Filter used when [`LOG_ENV`] is unset, empty or invalid.
pub const DEFAULT_FILTER: &str = "info";

/// The filter to install, plus the reason the configured value was rejected, if it was.
#[derive(Debug)]
pub struct ResolvedFilter {
    pub filter: EnvFilter,
    pub rejected: Option<String>,
}

/// Builds the log filter from the raw value of [`LOG_ENV`].
#[must_use]
pub fn resolve_filter(value: Option<&str>) -> ResolvedFilter {
    let default = || EnvFilter::new(DEFAULT_FILTER);
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => ResolvedFilter {
            filter: default(),
            rejected: None,
        },
        Some(directives) => match EnvFilter::try_new(directives) {
            Ok(filter) => ResolvedFilter {
                filter,
                rejected: None,
            },
            Err(err) => ResolvedFilter {
                filter: default(),
                rejected: Some(format!("invalid {LOG_ENV} value {directives:?}: {err}")),
            },
        },
    }
}

#[derive(Clone, Copy, Default, Debug, serde::Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LogCounts {
    pub errors: u64,
    pub warnings: u64,
}

/// Subscribers see the latest counts, including events before the webview attached.
/// Never call Tauri from a tracing callback (it can itself log).
#[derive(Clone)]
pub struct AppLog {
    counts: watch::Sender<LogCounts>,
    file: Option<Arc<Mutex<DailyLog>>>,
    opening: Arc<tokio::sync::Mutex<()>>,
}

impl AppLog {
    pub(crate) fn new(state: &Path) -> Self {
        let file = DailyLog::new(state).map(|log| Arc::new(Mutex::new(log)));
        Self {
            counts: watch::channel(LogCounts::default()).0,
            file,
            opening: Arc::default(),
        }
    }

    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<LogCounts> {
        self.counts.subscribe()
    }

    #[must_use]
    pub fn counts(&self) -> LogCounts {
        *self.counts.borrow()
    }

    #[must_use]
    pub fn path(&self) -> Option<PathBuf> {
        self.file.as_ref().map(|log| {
            log.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .current
                .clone()
        })
    }

    /// # Errors
    /// If there is no log or Neovim could not display it.
    pub async fn open(&self, nvim: &querymoon_nvim::session::Nvim) -> Result<(), String> {
        let _opening = self.opening.lock().await;
        let seen = self.counts();
        let path = self.path().ok_or("Log file unavailable. See stdout.")?;
        querymoon_nvim::session::open_log(nvim, &path).await?;
        // Keep events that arrived while Neovim was busy.
        self.counts.send_modify(|current| {
            current.errors -= seen.errors;
            current.warnings -= seen.warnings;
        });
        Ok(())
    }
}

impl<S: Subscriber> Layer<S> for AppLog {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        if let Some(log) = &self.file {
            let line = format_line(event);
            log.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .write(time::OffsetDateTime::now_utc().date(), &line);
        }
        match *event.metadata().level() {
            Level::WARN => self.counts.send_modify(|counts| counts.warnings += 1),
            Level::ERROR => self.counts.send_modify(|counts| counts.errors += 1),
            _ => {}
        }
    }
}

// Don't persist arbitrary dependency, frontend or database payloads (including
// SQL, bind parameters and Neovim RPC). Keep their source and severity.
fn format_line(event: &Event<'_>) -> String {
    let meta = event.metadata();
    let target = meta.target();
    let mut fields = String::new();
    if matches!(
        target,
        "querymoon_lib"
            | "querymoon_lib::logging"
            | "querymoon_lib::fonts"
            | "querymoon_lib::runtime_dir"
            | "querymoon_lib::watcher"
            | "querymoon_lsp::socket"
            | "querymoon_nvim::ui"
    ) {
        let _ = DefaultFields::new().format_fields(
            tracing_subscriber::fmt::format::Writer::new(&mut fields),
            event,
        );
    } else {
        fields = format!(
            "{}:{} (details omitted)",
            meta.file().unwrap_or("unknown"),
            meta.line().unwrap_or(0)
        );
    }
    format!(
        "{} pid={} {} {}: {}\n",
        time::OffsetDateTime::now_utc(),
        std::process::id(),
        meta.level(),
        target,
        fields.replace(['\n', '\r'], " ")
    )
}

struct DailyLog {
    writer: RollingFileAppender,
    current: PathBuf,
    date: time::Date,
}

impl DailyLog {
    fn new(state: &Path) -> Option<Self> {
        Self::open(state, time::OffsetDateTime::now_utc().date())
    }

    fn open(state: &Path, date: time::Date) -> Option<Self> {
        let name = format!("querymoon.{date}.log");
        // Automatic rotation silently retains yesterday's descriptor on failure.
        // Open each day's appender explicitly so its path and writer change together.
        let writer = RollingFileAppender::builder()
            .rotation(Rotation::NEVER)
            .filename_prefix(&name)
            .build(state)
            .map_err(|err| eprintln!("Cannot open querymoon log: {err}"))
            .ok()?;
        prune(state);
        Some(Self {
            writer,
            current: state.join(name),
            date,
        })
    }

    fn write(&mut self, date: time::Date, line: &str) {
        if date != self.date
            && let Some(state) = self.current.parent()
            && let Some(next) = Self::open(state, date)
        {
            *self = next;
        }
        if let Err(err) = self.writer.write_all(line.as_bytes()) {
            eprintln!("Cannot write querymoon log: {err}");
        }
    }
}

// max_log_files prunes *before* opening, even on same-day restarts.
// Prune after opening instead, matching only our own dated files in state.
fn prune(state: &Path) {
    let Ok(entries) = std::fs::read_dir(state) else {
        return;
    };
    let mut logs = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let date = name.strip_prefix("querymoon.")?.strip_suffix(".log")?;
            let parsed = time::Date::parse(
                date,
                &time::format_description::well_known::Iso8601::DEFAULT,
            )
            .ok()?;
            (date == parsed.to_string()).then(|| entry.path())
        })
        .collect::<Vec<_>>();
    logs.sort_unstable();
    for path in logs.iter().take(logs.len().saturating_sub(7)) {
        let _ = std::fs::remove_file(path);
    }
}

/// Install stdout, daily logging and unread counts under one filter.
pub fn init(value: Option<&str>, state: &Path) -> AppLog {
    let ResolvedFilter { filter, rejected } = resolve_filter(value);
    let log = AppLog::new(state);
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .with(log.clone())
        .try_init();
    if rejected.is_some() {
        tracing::warn!("invalid QUERYMOON_LOG; using default filter {DEFAULT_FILTER:?}");
    }
    if log.file.is_none() {
        tracing::warn!(
            "file logging unavailable in {}; using stdout",
            state.display()
        );
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_value_uses_default() {
        let resolved = resolve_filter(None);
        assert_eq!(resolved.filter.to_string(), DEFAULT_FILTER);
        assert!(resolved.rejected.is_none());
    }

    #[test]
    fn blank_value_uses_default() {
        let resolved = resolve_filter(Some("   "));
        assert_eq!(resolved.filter.to_string(), DEFAULT_FILTER);
        assert!(resolved.rejected.is_none());
    }

    #[test]
    fn valid_directives_are_used() {
        let resolved = resolve_filter(Some(" debug,querymoon_lib=trace "));
        let rendered = resolved.filter.to_string();
        assert!(rendered.contains("querymoon_lib=trace"), "{rendered}");
        assert!(rendered.contains("debug"), "{rendered}");
        assert!(resolved.rejected.is_none());
    }

    #[test]
    fn invalid_directives_fall_back_and_report() {
        let resolved = resolve_filter(Some("info,=[bad"));
        assert_eq!(resolved.filter.to_string(), DEFAULT_FILTER);
        let reason = resolved.rejected.expect("invalid value must be reported");
        assert!(reason.contains(LOG_ENV), "{reason}");
        assert!(reason.contains("info,=[bad"), "{reason}");
    }

    #[test]
    fn daily_file_and_counts_follow_filter_without_database_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let log = AppLog::new(dir.path());
        let subscriber = tracing_subscriber::registry()
            .with(EnvFilter::new("info"))
            .with(log.clone());
        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!("ignored");
            tracing::info!(target: "querymoon_lib", "started");
            tracing::warn!(target: "tokio_postgres", "secret");
            tracing::error!("failed");
        });
        assert_eq!(
            log.counts(),
            LogCounts {
                errors: 1,
                warnings: 1
            }
        );
        let text = std::fs::read_to_string(log.path().unwrap()).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(text.contains("started"));
        assert!(!text.contains("secret"));
        assert!(
            text.lines()
                .all(|l| l.contains(&format!("pid={}", std::process::id())))
        );
    }

    #[test]
    fn failed_rollover_keeps_the_open_file_and_retries() {
        let dir = tempfile::tempdir().unwrap();
        let today = time::OffsetDateTime::now_utc().date();
        let tomorrow = today.next_day().unwrap();
        let mut log = DailyLog::open(dir.path(), today).unwrap();
        let original = log.current.clone();
        let next = dir.path().join(format!("querymoon.{tomorrow}.log"));
        std::fs::create_dir(&next).unwrap();

        log.write(tomorrow, "still here");
        assert_eq!(log.current, original);
        assert_eq!(std::fs::read_to_string(&original).unwrap(), "still here");

        std::fs::remove_dir(&next).unwrap();
        log.write(tomorrow, "recovered");
        assert_eq!(log.current, next);
        assert_eq!(std::fs::read_to_string(&next).unwrap(), "recovered");
    }

    #[test]
    fn keeps_seven_daily_files_even_when_restarted() {
        let dir = tempfile::tempdir().unwrap();
        for day in 1..=8 {
            std::fs::write(dir.path().join(format!("querymoon.2020-01-0{day}.log")), "").unwrap();
        }
        let other = dir.path().join("querymoon.other.log");
        std::fs::write(&other, "").unwrap();
        for _ in 0..2 {
            assert!(AppLog::new(dir.path()).path().is_some());
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 8);
        assert!(other.exists());
        assert!(AppLog::new(&other).path().is_none());
    }
}

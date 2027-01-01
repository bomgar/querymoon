//! The connections in a working directory:
//! `<working_dir>/connections/<id>/connection.toml` plus `<id>/sql/*.sql`.

use crate::config::{self, ConnectionConfig, ConnectionId};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Name of the directory holding all connections inside the working directory.
pub const CONNECTIONS_DIR: &str = "connections";
/// File name of a connection's config.
pub const CONFIG_FILE: &str = "connection.toml";
/// Subdirectory of a connection holding its SQL files.
pub const SQL_DIR: &str = "sql";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StoreError {
    #[error("connection {0} does not exist")]
    NotFound(ConnectionId),
    #[error("connection {0} already exists")]
    AlreadyExists(ConnectionId),
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
    #[error("{path}: {message}")]
    Invalid { path: PathBuf, message: String },
}

fn io(path: &Path, err: &std::io::Error) -> StoreError {
    StoreError::Io {
        path: path.to_path_buf(),
        message: err.to_string(),
    }
}

/// One connection directory as found on disk. The config may be invalid; the
/// connection is still listed so the problem can be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionEntry {
    pub id: ConnectionId,
    pub dir: PathBuf,
    pub config: Result<ConnectionConfig, String>,
}

/// A SQL file of a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlFile {
    pub name: String,
    pub path: PathBuf,
}

/// Access to the connections of one working directory.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// The store for `working_dir` (its `connections/` subdirectory).
    #[must_use]
    pub fn new(working_dir: &Path) -> Self {
        Self {
            root: working_dir.join(CONNECTIONS_DIR),
        }
    }

    /// The `connections/` directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Directory of a connection.
    #[must_use]
    pub fn dir(&self, id: &ConnectionId) -> PathBuf {
        self.root.join(id.as_str())
    }

    fn config_path(&self, id: &ConnectionId) -> PathBuf {
        self.dir(id).join(CONFIG_FILE)
    }

    /// Directory of a connection's SQL files.
    #[must_use]
    pub fn sql_dir(&self, id: &ConnectionId) -> PathBuf {
        self.dir(id).join(SQL_DIR)
    }

    /// All connections (directories with a `connection.toml` and a valid id),
    /// sorted by id. A missing `connections/` directory means no connections.
    ///
    /// # Errors
    ///
    /// If the `connections/` directory exists but cannot be read.
    pub fn list(&self) -> Result<Vec<ConnectionEntry>, StoreError> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(io(&self.root, &err)),
        };
        let mut found: Vec<ConnectionEntry> = entries
            .filter_map(Result::ok)
            .filter(|e| e.path().join(CONFIG_FILE).is_file())
            .filter_map(|e| {
                let id = ConnectionId::new(e.file_name().to_str()?).ok()?;
                let config = self.load(&id).map_err(|err| match err {
                    StoreError::Invalid { message, .. } => message,
                    other => other.to_string(),
                });
                Some(ConnectionEntry {
                    dir: e.path(),
                    id,
                    config,
                })
            })
            .collect();
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }

    /// Reads and validates a connection's config.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`], [`StoreError::Io`] or [`StoreError::Invalid`].
    pub fn load(&self, id: &ConnectionId) -> Result<ConnectionConfig, StoreError> {
        let path = self.config_path(id);
        let text = std::fs::read_to_string(&path).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                StoreError::NotFound(id.clone())
            } else {
                io(&path, &err)
            }
        })?;
        config::parse(&text).map_err(|message| StoreError::Invalid { path, message })
    }

    /// Creates a new connection directory with its config and `sql/` directory.
    ///
    /// # Errors
    ///
    /// [`StoreError::AlreadyExists`] or [`StoreError::Io`].
    pub fn create(&self, id: &ConnectionId, config: &ConnectionConfig) -> Result<(), StoreError> {
        let path = self.config_path(id);
        if path.exists() {
            return Err(StoreError::AlreadyExists(id.clone()));
        }
        let sql = self.sql_dir(id);
        std::fs::create_dir_all(&sql).map_err(|e| io(&sql, &e))?;
        std::fs::write(&path, config::to_toml(config)).map_err(|e| io(&path, &e))
    }

    /// Updates an existing connection's config, keeping comments in the file.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] or [`StoreError::Io`].
    pub fn update(&self, id: &ConnectionId, config: &ConnectionConfig) -> Result<(), StoreError> {
        let path = self.config_path(id);
        let existing = std::fs::read_to_string(&path).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                StoreError::NotFound(id.clone())
            } else {
                io(&path, &err)
            }
        })?;
        std::fs::write(&path, config::update_toml(&existing, config)).map_err(|e| io(&path, &e))
    }

    /// Sets or removes a connection's `default_schema`, keeping the rest of the file.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`], [`StoreError::Io`], or [`StoreError::Invalid`] if
    /// the file is not valid TOML.
    pub fn set_default_schema(
        &self,
        id: &ConnectionId,
        schema: Option<&str>,
    ) -> Result<(), StoreError> {
        let path = self.config_path(id);
        let existing = std::fs::read_to_string(&path).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                StoreError::NotFound(id.clone())
            } else {
                io(&path, &err)
            }
        })?;
        let updated = config::set_default_schema(&existing, schema).map_err(|message| {
            StoreError::Invalid {
                path: path.clone(),
                message,
            }
        })?;
        std::fs::write(&path, updated).map_err(|e| io(&path, &e))
    }

    /// Deletes a connection's config. SQL files are kept; empty directories are
    /// removed.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] or [`StoreError::Io`].
    pub fn delete(&self, id: &ConnectionId) -> Result<(), StoreError> {
        let path = self.config_path(id);
        std::fs::remove_file(&path).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                StoreError::NotFound(id.clone())
            } else {
                io(&path, &err)
            }
        })?;
        // Only succeed when empty: never delete SQL files.
        let _ = std::fs::remove_dir(self.sql_dir(id));
        let _ = std::fs::remove_dir(self.dir(id));
        Ok(())
    }

    /// The connection's `*.sql` files (top level of `sql/`), sorted by name.
    ///
    /// # Errors
    ///
    /// If `sql/` exists but cannot be read. A missing directory means no files.
    pub fn sql_files(&self, id: &ConnectionId) -> Result<Vec<SqlFile>, StoreError> {
        let dir = self.sql_dir(id);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(io(&dir, &err)),
        };
        let mut files: Vec<SqlFile> = entries
            .filter_map(Result::ok)
            .filter(|e| e.path().is_file())
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                let is_sql = Path::new(&name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("sql"));
                (is_sql && !name.starts_with('.')).then(|| SqlFile {
                    path: e.path(),
                    name,
                })
            })
            .collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(files)
    }

    /// Resolves a SQLite path from the config: absolute, `~/…` (with `home`) or
    /// relative to the connection directory.
    #[must_use]
    pub fn sqlite_path(&self, id: &ConnectionId, raw: &str, home: &Path) -> PathBuf {
        if raw == "~" {
            return home.to_path_buf();
        }
        if let Some(rest) = raw.strip_prefix("~/") {
            return home.join(rest);
        }
        let path = Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.dir(id).join(path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Engine, SqliteConfig};

    fn id(s: &str) -> ConnectionId {
        ConnectionId::new(s).unwrap()
    }

    fn sqlite(path: &str) -> ConnectionConfig {
        ConnectionConfig {
            name: None,
            unfiltered_writes: crate::config::UnfilteredWrites::default(),
            engine: Engine::Sqlite(SqliteConfig { path: path.into() }),
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        (dir, store)
    }

    #[test]
    fn empty_without_connections_dir() {
        let (_dir, store) = store();
        assert_eq!(store.list().unwrap(), vec![]);
        assert!(store.root().ends_with(CONNECTIONS_DIR));
    }

    #[test]
    fn create_list_load_update_delete() {
        let (_dir, store) = store();
        let a = id("a");
        store.create(&a, &sqlite("a.db")).unwrap();
        assert!(store.sql_dir(&a).is_dir());
        assert_eq!(
            store.create(&a, &sqlite("x.db")),
            Err(StoreError::AlreadyExists(a.clone()))
        );
        assert_eq!(store.load(&a).unwrap(), sqlite("a.db"));

        store.update(&a, &sqlite("b.db")).unwrap();
        assert_eq!(store.load(&a).unwrap(), sqlite("b.db"));

        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, a);
        assert_eq!(listed[0].config, Ok(sqlite("b.db")));

        store.delete(&a).unwrap();
        assert!(!store.dir(&a).exists());
        assert_eq!(store.delete(&a), Err(StoreError::NotFound(a.clone())));
        assert_eq!(store.load(&a), Err(StoreError::NotFound(a.clone())));
        assert_eq!(
            store.update(&a, &sqlite("c.db")),
            Err(StoreError::NotFound(a))
        );
    }

    #[test]
    fn delete_keeps_sql_files() {
        let (_dir, store) = store();
        let a = id("a");
        store.create(&a, &sqlite("a.db")).unwrap();
        std::fs::write(store.sql_dir(&a).join("q.sql"), "select 1").unwrap();
        store.delete(&a).unwrap();
        assert!(store.sql_dir(&a).join("q.sql").is_file());
        assert_eq!(store.list().unwrap(), vec![]);
    }

    #[test]
    fn list_skips_non_connections_and_reports_invalid_configs() {
        let (_dir, store) = store();
        store.create(&id("good"), &sqlite("g.db")).unwrap();
        std::fs::create_dir_all(store.root().join("no-config")).unwrap();
        std::fs::create_dir_all(store.root().join("bad id!")).unwrap();
        std::fs::write(store.root().join("bad id!").join(CONFIG_FILE), "").unwrap();
        std::fs::write(store.root().join("stray.txt"), "").unwrap();
        let broken = store.root().join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join(CONFIG_FILE), "engine = \"postgres\"").unwrap();

        let listed = store.list().unwrap();
        let ids: Vec<_> = listed.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["broken", "good"]);
        assert!(
            listed[0]
                .config
                .as_ref()
                .unwrap_err()
                .contains("`user` is required")
        );
    }

    #[test]
    fn sql_files_are_listed_sorted_and_filtered() {
        let (_dir, store) = store();
        let a = id("a");
        assert_eq!(store.sql_files(&a).unwrap(), vec![]);
        store.create(&a, &sqlite("a.db")).unwrap();
        let sql = store.sql_dir(&a);
        for name in ["b.sql", "A.SQL", "notes.txt", ".hidden.sql"] {
            std::fs::write(sql.join(name), "").unwrap();
        }
        std::fs::create_dir(sql.join("dir.sql")).unwrap();
        let names: Vec<_> = store
            .sql_files(&a)
            .unwrap()
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(names, ["A.SQL", "b.sql"]);
    }

    #[test]
    fn io_errors_are_reported_with_path() {
        let (dir, _) = store();
        // A file where the connections directory should be.
        std::fs::write(dir.path().join(CONNECTIONS_DIR), "").unwrap();
        let store = Store::new(dir.path());
        let err = store.list().unwrap_err();
        assert!(matches!(err, StoreError::Io { .. }), "{err:?}");
        assert!(err.to_string().contains(CONNECTIONS_DIR));
        assert!(store.create(&id("a"), &sqlite("a.db")).is_err());
    }

    #[test]
    fn invalid_config_errors_carry_the_path() {
        let (_dir, store) = store();
        let a = id("a");
        store.create(&a, &sqlite("a.db")).unwrap();
        std::fs::write(store.dir(&a).join(CONFIG_FILE), "engine = 1").unwrap();
        let err = store.load(&a).unwrap_err();
        assert!(err.to_string().contains(CONFIG_FILE), "{err}");
    }

    #[test]
    fn sqlite_paths_resolve() {
        let (_dir, store) = store();
        let a = id("a");
        let home = Path::new("/home/u");
        assert_eq!(
            store.sqlite_path(&a, "/abs/x.db", home),
            PathBuf::from("/abs/x.db")
        );
        assert_eq!(
            store.sqlite_path(&a, "~/x.db", home),
            PathBuf::from("/home/u/x.db")
        );
        assert_eq!(store.sqlite_path(&a, "~", home), PathBuf::from("/home/u"));
        assert_eq!(
            store.sqlite_path(&a, "x.db", home),
            store.dir(&a).join("x.db")
        );
    }
}

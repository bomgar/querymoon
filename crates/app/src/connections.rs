//! Connections of the working directory: the tree shown in the UI, lazily opened
//! metadata sessions, and create/update/delete/test of connections.

use crate::password_command::Launch;
use crate::passwords::{NO_PASSWORD, PasswordRequest, Passwords, Purpose};
use crate::tokens::{ConnectionTokens, Key, PasswordCommand, Tokens};
use querymoon_db::config::{ConnectionConfig, ConnectionId, Engine, PasswordSource};
use querymoon_db::driver::{
    Asking, ConnectTarget, Constraint, Credentials, Index, RelationKind, Routine, RoutineKind,
    Sequence, Session, Trigger,
};
use querymoon_db::secrets::{self, SecretStore};
use querymoon_db::store::{Store, StoreError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Event emitted when connections or their SQL files changed on disk.
pub const CHANGED_EVENT: &str = "connections-changed";

/// The error of a connect that was overtaken by closing the connection
/// (disconnect, database switch, save, delete): its session is discarded.
pub const CLOSED_WHILE_CONNECTING: &str = "the connection was closed while connecting";

/// Whether a connection's metadata session is open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", tag = "state", content = "message")]
pub enum ConnectionStatus {
    Disconnected,
    Connected,
    Failed(String),
}

/// A top-level tree entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSummary {
    pub id: String,
    /// Display name (`name` from the config, else the id).
    pub label: String,
    /// The `engine` tag of [`Engine`] (`postgres`, ...), or `None` if the config
    /// is invalid.
    #[cfg_attr(feature = "ts", ts(type = r#"Engine["engine"] | null"#))]
    pub engine: Option<String>,
    /// Why the config cannot be used, if it cannot.
    pub config_error: Option<String>,
    pub status: ConnectionStatus,
}

/// Identifies a tree node whose children are requested.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum NodeRef {
    #[serde(rename_all = "camelCase")]
    Connection { connection_id: String },
    #[serde(rename_all = "camelCase")]
    SqlFolder { connection_id: String },
    /// A database of a PostgreSQL server: the schemas of the active one.
    #[serde(rename_all = "camelCase")]
    Database {
        connection_id: String,
        database: String,
    },
    #[serde(rename_all = "camelCase")]
    Schema {
        connection_id: String,
        schema: String,
    },
    #[serde(rename_all = "camelCase")]
    Group {
        connection_id: String,
        schema: String,
        group: GroupKind,
    },
    #[serde(rename_all = "camelCase")]
    Relation {
        connection_id: String,
        schema: String,
        relation: String,
        /// Tables get a Constraints folder (from [`TreeNode::Relation`]).
        relation_kind: RelationKind,
        /// Whether to offer an Indexes folder (from [`TreeNode::Relation`]).
        #[serde(default)]
        indexable: bool,
    },
    #[serde(rename_all = "camelCase")]
    Folder {
        connection_id: String,
        schema: String,
        relation: String,
        folder: FolderKind,
    },
}

/// A group of objects under a schema, in the order the tree lists them. The
/// names are those of [`RelationKind`] for tables and views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum GroupKind {
    Table,
    View,
    Function,
    Procedure,
    Sequence,
}

impl GroupKind {
    const ALL: [Self; 5] = [
        Self::Table,
        Self::View,
        Self::Function,
        Self::Procedure,
        Self::Sequence,
    ];
}

/// A folder under a relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum FolderKind {
    Columns,
    Indexes,
    Constraints,
    /// Tables only.
    Triggers,
}

/// A child node in the tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum TreeNode {
    #[serde(rename_all = "camelCase")]
    SqlFolder {
        connection_id: String,
        count: usize,
    },
    #[serde(rename_all = "camelCase")]
    SqlFile {
        connection_id: String,
        name: String,
        path: PathBuf,
    },
    /// A database of a PostgreSQL server (decision record 0029). Only the
    /// active one, which the connection's session is connected to, expands.
    #[serde(rename_all = "camelCase")]
    Database {
        connection_id: String,
        name: String,
        active: bool,
    },
    #[serde(rename_all = "camelCase")]
    Schema {
        connection_id: String,
        name: String,
        /// The connection's default schema (searched first for unqualified names).
        is_default: bool,
    },
    #[serde(rename_all = "camelCase")]
    Group {
        connection_id: String,
        schema: String,
        group: GroupKind,
        count: usize,
    },
    #[serde(rename_all = "camelCase")]
    Relation {
        connection_id: String,
        schema: String,
        name: String,
        relation_kind: RelationKind,
        /// Tables and materialized views: shows an Indexes folder.
        indexable: bool,
        /// A materialized view (listed with the views, its own icon).
        materialized: bool,
    },
    /// A function or procedure (a leaf).
    Routine(Routine),
    /// A sequence (a leaf).
    Sequence(Sequence),
    /// Columns, Indexes, Constraints or Triggers of a relation, loaded when expanded.
    #[serde(rename_all = "camelCase")]
    Folder {
        connection_id: String,
        schema: String,
        relation: String,
        folder: FolderKind,
    },
    #[serde(rename_all = "camelCase")]
    Column {
        name: String,
        data_type: String,
        nullable: bool,
        primary_key: bool,
        foreign_key: bool,
    },
    Index(Index),
    Constraint(Constraint),
    Trigger(Trigger),
    /// Informational leaf, e.g. "no tables" or a connection error.
    Message {
        text: String,
        error: bool,
        /// Stands for children that could not be listed: the frontend keeps
        /// what was expanded or selected there. Errors always do.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
        incomplete: bool,
    },
}

/// How the stored password changes when saving a connection.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", tag = "action", content = "value")]
pub enum PasswordChange {
    Keep,
    Set(String),
    Clear,
    /// A password for a source that asks: kept in memory until the app quits,
    /// never stored (a stored one is removed, nothing uses it).
    Remember(String),
}

/// A connection as edited in the dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ConnectionDetails {
    pub id: String,
    pub config: ConnectionConfig,
    /// Whether the keychain holds a password for it.
    pub has_stored_password: bool,
}

fn parse_id(raw: &str) -> Result<ConnectionId, String> {
    ConnectionId::new(raw)
}

#[allow(clippy::needless_pass_by_value)] // Used as `map_err(store_err)`.
fn store_err(err: StoreError) -> String {
    err.to_string()
}

/// Reads an environment variable (injectable for tests).
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// A blocking secret-store call, run off the async runtime.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

/// The default schema a config names: PostgreSQL's `default_schema`, MySQL's
/// default database.
fn configured_schema(config: &ConnectionConfig) -> Option<String> {
    match &config.engine {
        Engine::Postgres(pg) => pg.default_schema.clone(),
        Engine::Mysql(my) => my.database.clone(),
        Engine::Sqlite(_) => None,
    }
}

fn set_configured_schema(config: &mut ConnectionConfig, schema: Option<String>) {
    match &mut config.engine {
        Engine::Postgres(pg) => pg.default_schema = schema,
        Engine::Mysql(my) => my.database = schema,
        Engine::Sqlite(_) => {}
    }
}

/// Keeps the cached config of `id` in step with a saved default schema, if it
/// still belongs to `session` (the one that applied it). A session opened
/// meanwhile kept the old config, so reconciling replaces it. Returns whether
/// the cache changed.
fn cache_default_schema(
    entries: &mut HashMap<ConnectionId, Open>,
    id: &ConnectionId,
    session: &Arc<Session>,
    schema: Option<String>,
) -> bool {
    match entries.get_mut(id) {
        Some(entry) if Arc::ptr_eq(&entry.session, session) => {
            set_configured_schema(&mut entry.config, schema);
            true
        }
        _ => false,
    }
}

struct Open {
    /// The config as in `connection.toml` (without a switched database).
    config: ConnectionConfig,
    session: Arc<Session>,
}

/// A database switched to in the tree, for this run of the app (decision
/// record 0029), and the config it was switched from: it only applies while
/// `connection.toml` still names the same server, user and database.
struct SwitchedDatabase {
    database: String,
    base: ConnectionConfig,
}

/// The answer of the password dialog.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PasswordAnswer {
    pub password: String,
    /// Save it in the keychain (and make that the connection's source).
    pub save: bool,
}

/// A password from the connection's source.
enum Password {
    /// The password, `None` to connect without one.
    Known(Option<String>),
    /// Typed in the app (source `prompt`), but not yet.
    Ask,
}

/// The server a typed password belongs to: user, host and port. Not the
/// database, so it stays valid when switching databases on the same server.
fn server_of(config: &ConnectionConfig) -> String {
    match &config.engine {
        Engine::Postgres(pg) => format!("{}@{}:{}", pg.user, pg.host, pg.port),
        Engine::Mysql(my) => format!("{}@{}:{}", my.user, my.host, my.port),
        Engine::Sqlite(_) => String::new(),
    }
}

/// Whether a rejected password is asked for again (decision record 0028):
/// for passwords typed in the app or kept in the keychain, not for
/// environment variables, commands (they run again instead) or connections
/// without a password.
fn asks_again(config: &ConnectionConfig) -> bool {
    matches!(
        config.engine.password(),
        Some(PasswordSource::Prompt | PasswordSource::Keyring)
    )
}

/// Told when a connection's session closed (see [`Connections::on_closed`]).
pub type ClosedListener = Box<dyn Fn(&ConnectionId) + Send + Sync>;

/// Why connecting failed, and what `connection.toml` said when it did (or why
/// it could not be loaded).
struct Failure {
    message: String,
    saved: Result<Box<ConnectionConfig>, String>,
}

/// The connections of one working directory.
pub struct Connections {
    store: Store,
    home: PathBuf,
    secrets: Arc<dyn SecretStore>,
    env: EnvLookup,
    open: tokio::sync::Mutex<HashMap<ConnectionId, Open>>,
    /// Counts how often each connection was closed. Only changed while `open`
    /// is locked: a connect started before a close must not land after it.
    closings: std::sync::Mutex<HashMap<ConnectionId, u64>>,
    failures: std::sync::Mutex<HashMap<ConnectionId, Failure>>,
    passwords: Passwords,
    tokens: Arc<Tokens>,
    closed: std::sync::Mutex<Vec<ClosedListener>>,
    switched: std::sync::Mutex<HashMap<ConnectionId, SwitchedDatabase>>,
    /// Serialises [`Connections::set_default_schema`], so the server step and
    /// the save of concurrent calls happen in the same order.
    setting_default: tokio::sync::Mutex<()>,
}

impl Connections {
    #[must_use]
    pub fn new(store: Store, home: PathBuf, secrets: Arc<dyn SecretStore>, env: EnvLookup) -> Self {
        Self {
            store,
            home,
            secrets,
            env,
            open: tokio::sync::Mutex::default(),
            closings: std::sync::Mutex::default(),
            failures: std::sync::Mutex::default(),
            passwords: Passwords::default(),
            tokens: Arc::default(),
            closed: std::sync::Mutex::default(),
            switched: std::sync::Mutex::default(),
            setting_default: tokio::sync::Mutex::default(),
        }
    }

    fn switched(&self) -> std::sync::MutexGuard<'_, HashMap<ConnectionId, SwitchedDatabase>> {
        self.switched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The config a session connects with: `config` (from `connection.toml`)
    /// with the database switched to in the tree, if any. A switch made for
    /// another server, user or database in `connection.toml` is dropped.
    fn active_config(&self, id: &ConnectionId, mut config: ConnectionConfig) -> ConnectionConfig {
        let mut switched = self.switched();
        match switched.get(id) {
            Some(s) if same_server(&s.base, &config) => {
                if let Engine::Postgres(pg) = &mut config.engine {
                    pg.database.clone_from(&s.database);
                }
            }
            Some(_) => {
                switched.remove(id);
            }
            None => {}
        }
        config
    }

    /// The database a connection's session uses (or will use): the one
    /// switched to in the tree, else the configured one. `None` for SQLite,
    /// MySQL (its databases are the schema level) and unreadable configs.
    #[must_use]
    pub fn active_database(&self, id: &ConnectionId) -> Option<String> {
        let config = self.active_config(id, self.store.load(id).ok()?);
        match config.engine {
            Engine::Postgres(pg) => Some(pg.database),
            Engine::Mysql(_) | Engine::Sqlite(_) => None,
        }
    }

    /// Switches a PostgreSQL connection to another database of its server for
    /// this run of the app (`connection.toml` is not changed). The open session
    /// is closed (dependants are told, like on disconnect); the next use
    /// connects to the new database, with the password known for the server.
    /// Switching to the configured database removes the switch. Returns whether
    /// the database changed.
    ///
    /// # Errors
    ///
    /// Invalid id, unreadable config, a SQLite connection or an empty name.
    pub async fn switch_database(&self, raw_id: &str, database: &str) -> Result<bool, String> {
        let id = parse_id(raw_id)?;
        let config = self.store.load(&id).map_err(store_err)?;
        let Engine::Postgres(pg) = &config.engine else {
            return Err("only PostgreSQL connections have databases to switch to".into());
        };
        if database.is_empty() {
            return Err("no database given".into());
        }
        if self.active_database(&id).as_deref() == Some(database) {
            return Ok(false);
        }
        if pg.database == database {
            self.switched().remove(&id);
        } else {
            let switch = SwitchedDatabase {
                database: database.to_owned(),
                base: config.clone(),
            };
            self.switched().insert(id.clone(), switch);
        }
        self.close(&id).await;
        Ok(true)
    }

    /// Registers a dependant (e.g. the catalog cache) that is told whenever a
    /// connection is closed: disconnected, saved, deleted, or its config changed
    /// on disk. What it derived from the old session or config is stale then.
    pub fn on_closed(&self, listener: impl Fn(&ConnectionId) + Send + Sync + 'static) {
        self.closed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Box::new(listener));
    }

    /// The one place that tells dependants a connection closed.
    fn notify_closed(&self, id: &ConnectionId) {
        let listeners = self
            .closed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for listener in listeners.iter() {
            listener(id);
        }
    }

    /// The store (e.g. to watch its directory).
    #[must_use]
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// How a database file picked in the file dialog is written into the form:
    /// absolute, with the home directory abbreviated as `~`.
    #[must_use]
    pub fn picked_sqlite_path(&self, picked: &std::path::Path) -> String {
        crate::paths::display_path(picked, &self.home)
    }

    fn closings(&self) -> std::sync::MutexGuard<'_, HashMap<ConnectionId, u64>> {
        self.closings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// How often a connection was closed (read or changed with `open` locked).
    fn closed_count(&self, id: &ConnectionId) -> u64 {
        self.closings().get(id).copied().unwrap_or(0)
    }

    /// Marks a connection as closed: connects in flight are discarded when
    /// they finish. Call with `open` locked.
    fn mark_closed(&self, id: &ConnectionId) {
        let mut closings = self.closings();
        let count = closings.entry(id.clone()).or_insert(0);
        *count = count.wrapping_add(1);
    }

    fn failures(&self) -> std::sync::MutexGuard<'_, HashMap<ConnectionId, Failure>> {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether `connection.toml` still says what it did when connecting failed.
    fn still_applies(&self, id: &ConnectionId, failure: &Failure) -> bool {
        failure.saved == self.store.load(id).map(Box::new).map_err(store_err)
    }

    /// Why the last connect failed, while `connection.toml` still says the same.
    /// Forgotten otherwise: undoing the change does not bring it back. This does
    /// not wait for [`reconcile`](Self::reconcile), which runs a moment later.
    fn failure(&self, id: &ConnectionId) -> Option<String> {
        let mut failures = self.failures();
        let failure = failures.get(id)?;
        if self.still_applies(id, failure) {
            return Some(failure.message.clone());
        }
        failures.remove(id);
        None
    }

    /// Remembers why connecting failed. Ignored if the file changed meanwhile:
    /// the new configuration may already have a failure of its own.
    fn set_failure(&self, id: &ConnectionId, failure: Failure) {
        let mut failures = self.failures();
        if self.still_applies(id, &failure) {
            failures.insert(id.clone(), failure);
        }
    }

    fn clear_failure(&self, id: &ConnectionId) {
        self.failures().remove(id);
    }

    /// All connections with their status, sorted by id.
    ///
    /// # Errors
    ///
    /// The connections directory cannot be read.
    pub async fn list(&self) -> Result<Vec<ConnectionSummary>, String> {
        let entries = self.store.list().map_err(store_err)?;
        let open = self.open.lock().await;
        Ok(entries
            .into_iter()
            .map(|entry| {
                let status = if open.contains_key(&entry.id) {
                    ConnectionStatus::Connected
                } else if let Some(message) = self.failure(&entry.id) {
                    ConnectionStatus::Failed(message)
                } else {
                    ConnectionStatus::Disconnected
                };
                let (label, engine, config_error) = match &entry.config {
                    Ok(config) => (
                        config.name.clone().unwrap_or_else(|| entry.id.to_string()),
                        Some(config.engine.name().to_owned()),
                        None,
                    ),
                    Err(err) => (entry.id.to_string(), None, Some(err.clone())),
                };
                ConnectionSummary {
                    id: entry.id.to_string(),
                    label,
                    engine,
                    config_error,
                    status,
                }
            })
            .collect())
    }

    fn target(
        &self,
        id: &ConnectionId,
        config: &ConnectionConfig,
        password: impl Into<Credentials>,
    ) -> ConnectTarget {
        let password = password.into();
        match &config.engine {
            Engine::Postgres(pg) => ConnectTarget::Postgres {
                config: pg.clone(),
                password,
            },
            Engine::Mysql(my) => ConnectTarget::Mysql {
                config: my.clone(),
                password,
            },
            Engine::Sqlite(sqlite) => ConnectTarget::Sqlite {
                path: self.store.sqlite_path(id, &sqlite.path, &self.home),
            },
        }
    }

    /// What the password command of a connection logs in with; `None` for
    /// other sources.
    fn token_source(
        &self,
        id: &ConnectionId,
        config: &ConnectionConfig,
    ) -> Option<ConnectionTokens> {
        let Some(PasswordSource::Command(command)) = config.engine.password() else {
            return None;
        };
        let path = (self.env)("PATH").map(Into::into);
        let launch = Launch::new(path, &self.home, self.store.dir(id));
        Some(ConnectionTokens {
            tokens: Arc::clone(&self.tokens),
            key: Key {
                connection: id.clone(),
                server: server_of(config),
                ssl_mode: config.engine.ssl_mode().unwrap_or_default(),
                directory: launch.dir.clone(),
                command: command.clone(),
            },
            label: config.name.clone().unwrap_or_else(|| id.to_string()),
            launch,
        })
    }

    fn saved_command(&self, key: &Key) -> bool {
        self.store
            .load(&key.connection)
            .ok()
            .and_then(|config| self.token_source(&key.connection, &config))
            .is_some_and(|source| source.key == *key)
    }

    /// Password commands that are running.
    #[must_use]
    pub fn password_commands(&self) -> Vec<PasswordCommand> {
        self.tokens.running()
    }

    /// Allows the displayed command for this app session.
    pub fn approve_password_command(&self, run_id: u64) {
        self.tokens.approve(run_id);
    }

    /// Ends a password command; the actions waiting for it fail.
    pub fn cancel_password_command(&self, run_id: u64) {
        self.tokens.cancel(run_id);
    }

    /// Where starting and finished password commands are shown.
    pub fn on_password_command(&self, sink: crate::tokens::EventSink) {
        self.tokens.set_sink(sink);
    }

    /// Ends all password commands (the app exits).
    pub async fn end_password_commands(&self) {
        self.tokens.shut_down().await;
    }

    /// The password a connection's source gives, or [`Password::Ask`] when it
    /// must be asked for first. A password typed in the app (kept in memory for
    /// the server it was typed for) comes before the keychain.
    async fn password_for(
        &self,
        id: &ConnectionId,
        config: &ConnectionConfig,
    ) -> Result<Password, String> {
        let Some(source) = config.engine.password() else {
            return Ok(Password::Known(None));
        };
        if matches!(source, PasswordSource::Prompt | PasswordSource::Keyring)
            && let Some(kept) = self.passwords.known(id, &server_of(config))
        {
            return Ok(Password::Known(Some(kept)));
        }
        if *source == PasswordSource::Prompt {
            return Ok(Password::Ask);
        }
        let source = source.clone();
        let account = secrets::account_for(&self.store.dir(id));
        let store = Arc::clone(&self.secrets);
        let env = Arc::clone(&self.env);
        blocking(move || secrets::resolve_password(&source, &account, store.as_ref(), |v| env(v)))
            .await
            .map(Password::Known)
    }

    /// What the password dialog shows for a connection.
    fn password_request(
        id: &ConnectionId,
        config: &ConnectionConfig,
        wrong: bool,
        session: bool,
    ) -> PasswordRequest {
        let (target, keyring) = match &config.engine {
            Engine::Postgres(pg) => (
                format!("{}@{}:{}/{}", pg.user, pg.host, pg.port, pg.database),
                pg.password == PasswordSource::Keyring,
            ),
            Engine::Mysql(my) => (
                match &my.database {
                    Some(database) => format!("{}@{}:{}/{database}", my.user, my.host, my.port),
                    None => format!("{}@{}:{}", my.user, my.host, my.port),
                },
                my.password == PasswordSource::Keyring,
            ),
            Engine::Sqlite(_) => (String::new(), false),
        };
        PasswordRequest {
            request_id: 0,
            connection_id: id.to_string(),
            label: config.name.clone().unwrap_or_else(|| id.to_string()),
            target,
            wrong,
            purpose: if session {
                Purpose::Session
            } else {
                Purpose::Test
            },
            // Only a keychain connection offers (and ticks) saving: one that
            // asks keeps the password in memory only.
            can_save: session && keyring,
            save: session && keyring,
        }
    }

    /// Answers a password request from the dialog (`None`: cancelled). With
    /// `save`, the connection's source becomes the keychain and the password is
    /// stored there; otherwise it is kept in memory until the app quits.
    ///
    /// # Errors
    ///
    /// The password could not be saved (the request stays open then).
    pub async fn answer_password(
        &self,
        request_id: u64,
        answer: Option<PasswordAnswer>,
    ) -> Result<(), String> {
        let Some(request) = self.passwords.request(request_id) else {
            return Ok(()); // Already answered or cancelled.
        };
        if let Some(answer) = &answer
            && request.purpose == Purpose::Session
        {
            let id = parse_id(&request.connection_id)?;
            let config = self.store.load(&id).map_err(store_err)?;
            if request.can_save && answer.save {
                self.save_in_keychain(&id, config, &answer.password).await?;
                self.passwords.forget(&id);
            } else {
                self.passwords
                    .keep(&id, &server_of(&config), answer.password.clone());
            }
        }
        self.passwords
            .answer(request_id, answer.as_ref().map(|a| a.password.as_str()));
        Ok(())
    }

    /// Stores a password in the keychain and makes it the connection's source.
    async fn save_in_keychain(
        &self,
        id: &ConnectionId,
        mut config: ConnectionConfig,
        password: &str,
    ) -> Result<(), String> {
        let account = secrets::account_for(&self.store.dir(id));
        let store = Arc::clone(&self.secrets);
        let secret = password.to_owned();
        blocking(move || store.set(&account, &secret))
            .await
            .map_err(|e| format!("the password could not be stored in the keychain: {e}"))?;
        if let Some(source) = config.engine.password_mut()
            && *source != PasswordSource::Keyring
        {
            *source = PasswordSource::Keyring;
            self.store.update(id, &config).map_err(store_err)?;
        }
        Ok(())
    }

    /// Password requests not answered yet.
    #[must_use]
    pub fn password_requests(&self) -> Vec<PasswordRequest> {
        self.passwords.pending()
    }

    /// Where password requests are shown.
    pub fn on_password_request(&self, sink: crate::passwords::RequestSink) {
        self.passwords.set_sink(sink);
    }

    /// The open session of a connection, connecting first if needed (asking for
    /// a password if one is needed: for actions the user started).
    ///
    /// # Errors
    ///
    /// The config is invalid, the password cannot be resolved or was not given,
    /// or connecting fails.
    pub async fn session(&self, raw_id: &str) -> Result<Arc<Session>, String> {
        self.session_with(raw_id, Asking::User)
            .await?
            .ok_or_else(|| NO_PASSWORD.to_owned())
    }

    /// Like [`session`](Self::session), but never asks for a password (for
    /// background work such as live checks): `None` while it is not known yet,
    /// and when the connection was closed while connecting (not a failure to
    /// report: the next use connects again).
    ///
    /// # Errors
    ///
    /// The config is invalid, the password cannot be resolved or connecting fails.
    pub async fn background_session(&self, raw_id: &str) -> Result<Option<Arc<Session>>, String> {
        self.session_with(raw_id, Asking::Never).await
    }

    async fn session_with(
        &self,
        raw_id: &str,
        asking: Asking,
    ) -> Result<Option<Arc<Session>>, String> {
        let id = parse_id(raw_id)?;
        let closed = {
            let open = self.open.lock().await;
            if let Some(open) = open.get(&id) {
                return Ok(Some(Arc::clone(&open.session)));
            }
            self.closed_count(&id)
        };
        // Connecting may take long (slow server, password dialog); the lock is
        // not held meanwhile.
        let result = self.open_session(&id, asking).await;
        let mut open = self.open.lock().await;
        // The watcher sees only cached sessions. Check the snapshot under
        // the same lock as reconcile before publishing a slow login.
        let changed = match &result {
            Ok(Some((saved, _))) => self.config_changed(&id, saved),
            Ok(None) => false,
            // The change itself may have cancelled the command. Other failures
            // are told to the user, but not kept (see `set_failure`).
            Err(failure) => failure.saved.as_deref().is_ok_and(|saved| {
                matches!(saved.engine.password(), Some(PasswordSource::Command(_)))
                    && self.config_changed(&id, saved)
            }),
        };
        if self.closed_count(&id) != closed || changed {
            // Closed meanwhile (e.g. switched to another database, or its file
            // changed): neither this session nor its failure may outlive that.
            // Background work just skips this round.
            return match asking {
                Asking::Never => Ok(None),
                Asking::User => Err(CLOSED_WHILE_CONNECTING.to_owned()),
            };
        }
        match result {
            Ok(Some((config, session))) => {
                self.clear_failure(&id);
                // Another request may have connected meanwhile; keep the first session.
                let entry = open.entry(id).or_insert(Open {
                    config,
                    session: Arc::new(session),
                });
                Ok(Some(Arc::clone(&entry.session)))
            }
            Ok(None) => Ok(None),
            Err(failure) => {
                let message = failure.message.clone();
                self.set_failure(&id, failure);
                Err(message)
            }
        }
    }

    /// A new session of its own (not shared, not cached), e.g. for an export
    /// that must not disturb the shared session's open result.
    ///
    /// # Errors
    ///
    /// The config is invalid or changed meanwhile, the password cannot be
    /// resolved or was not given, or connecting fails.
    pub async fn connect_separate(&self, id: &ConnectionId) -> Result<Session, String> {
        let (saved, session) = self
            .open_session(id, Asking::User)
            .await
            .map_err(|failure| failure.message)?
            .ok_or_else(|| NO_PASSWORD.to_owned())?;
        if self.config_changed(id, &saved) {
            return Err(CLOSED_WHILE_CONNECTING.to_owned());
        }
        Ok(session)
    }

    /// Whether `connection.toml` no longer says `saved`, or is gone.
    fn config_changed(&self, id: &ConnectionId, saved: &ConnectionConfig) -> bool {
        self.store.load(id).as_ref().ok() != Some(saved)
    }

    /// Connects with the configured password source. When the password must be
    /// typed (source `prompt`) or the server rejected it (`prompt`, `keyring`),
    /// asks for one — unless `asking` is [`Asking::Never`]: then `None` while no
    /// password is known, and a rejected one is an error.
    ///
    /// A password command's tokens are the session's own business (it needs
    /// them as long as it lives); background work gets `None` without a usable one.
    ///
    /// A failure comes with the configuration of the last attempt: the file may
    /// change while a password dialog is open.
    async fn open_session(
        &self,
        id: &ConnectionId,
        asking: Asking,
    ) -> Result<Option<(ConnectionConfig, Session)>, Failure> {
        let mut typed: Option<String> = None;
        loop {
            // Loaded again each time: saving in the keychain changes the source.
            let saved = self.store.load(id).map_err(|err| {
                let message = store_err(err);
                Failure {
                    saved: Err(message.clone()),
                    message,
                }
            })?;
            let failed = |message| Failure {
                message,
                saved: Ok(Box::new(saved.clone())),
            };
            let config = self.active_config(id, saved.clone());
            if let Some(source) = self.token_source(id, &config) {
                self.tokens.track(&source.key);
                let target = self.target(id, &config, Credentials::Tokens(Arc::new(source)));
                return match Session::connect_as(&target, asking).await {
                    Ok(session) => Ok(Some((saved, session))),
                    Err(err) if err.login_rejected && asking == Asking::Never => Ok(None),
                    Err(err) => Err(failed(err.message)),
                };
            }
            let password = match typed.take() {
                Some(password) => Some(password),
                None => match self.password_for(id, &config).await.map_err(failed)? {
                    Password::Known(password) => password,
                    Password::Ask if asking == Asking::Never => return Ok(None),
                    Password::Ask => {
                        let request = Self::password_request(id, &config, false, true);
                        typed = Some(self.passwords.ask(id, request).await.map_err(failed)?);
                        continue;
                    }
                },
            };
            let err = match Session::connect(&self.target(id, &config, password.clone())).await {
                Ok(session) => return Ok(Some((saved, session))),
                Err(err) => err,
            };
            if !(err.auth_failed && asking == Asking::User && asks_again(&config)) {
                return Err(failed(err.message));
            }
            // Another action may have got a new password meanwhile: try that.
            if let Password::Known(now @ Some(_)) =
                self.password_for(id, &config).await.map_err(failed)?
                && now != password
            {
                continue;
            }
            self.passwords.forget(id);
            let request = Self::password_request(id, &config, password.is_some(), true);
            typed = Some(self.passwords.ask(id, request).await.map_err(failed)?);
        }
    }

    /// The configured default schema of a connection: PostgreSQL's
    /// `default_schema`, MySQL's default database.
    fn default_schema(&self, id: &ConnectionId) -> Option<String> {
        configured_schema(&self.store.load(id).ok()?)
    }

    /// Sets (or clears) a connection's default schema (MySQL: its default
    /// database): applied to an open session first, and only saved in its
    /// `connection.toml` once the server accepted it, so a rejected setting
    /// leaves file, cache and session as they were. With an open session the
    /// change also fails when that session cannot apply it (e.g. its
    /// connection was lost); without one it is only saved.
    ///
    /// # Errors
    ///
    /// Invalid id, a SQLite connection, an unreadable/unwritable file, or the
    /// server refused the setting.
    pub async fn set_default_schema(
        &self,
        raw_id: &str,
        schema: Option<String>,
    ) -> Result<(), String> {
        let id = parse_id(raw_id)?;
        let config = self.store.load(&id).map_err(store_err)?;
        if matches!(config.engine, Engine::Sqlite(_)) {
            return Err("SQLite connections have no default schema".into());
        }
        let _serialised = self.setting_default.lock().await;
        let open = self
            .open
            .lock()
            .await
            .get(&id)
            .map(|entry| (Arc::clone(&entry.session), configured_schema(&entry.config)));
        if let Some((session, _)) = &open {
            session
                .set_default_schema(schema.clone())
                .await
                .map_err(|e| e.0)?;
        }
        // Held while saving, so the file watcher cannot compare the new file
        // with the old cached config and drop the session.
        let mut entries = self.open.lock().await;
        if let Err(err) = self.store.set_default_schema(&id, schema.as_deref()) {
            drop(entries);
            if let Some((session, previous)) = open {
                // Best effort: the session goes back to what the file says.
                let _ = session.set_default_schema(previous).await;
            }
            return Err(store_err(err));
        }
        if let Some((session, _)) = &open {
            cache_default_schema(&mut entries, &id, session, schema);
        }
        Ok(())
    }

    /// Closes a connection's session (no-op if not open), clears its error and
    /// tells dependants.
    ///
    /// # Errors
    ///
    /// The id is invalid.
    /// A database switched to in the tree stays switched (decision record 0029).
    pub async fn disconnect(&self, raw_id: &str) -> Result<(), String> {
        let id = parse_id(raw_id)?;
        self.close(&id).await;
        Ok(())
    }

    /// The connection's open session, if any (never connects).
    pub async fn existing_session(&self, id: &ConnectionId) -> Option<Arc<Session>> {
        self.open
            .lock()
            .await
            .get(id)
            .map(|open| Arc::clone(&open.session))
    }

    /// Whether the connection has an open session (it is not connected by asking).
    pub async fn is_connected(&self, id: &ConnectionId) -> bool {
        self.open.lock().await.contains_key(id)
    }

    /// Closes a connection's session, also one still connecting (it is
    /// discarded when it finishes), clears its error and tells dependants.
    async fn close(&self, id: &ConnectionId) {
        {
            let mut open = self.open.lock().await;
            open.remove(id);
            self.mark_closed(id);
            self.clear_failure(id);
        }
        self.notify_closed(id);
    }

    /// Drops sessions whose config changed or disappeared on disk and tells
    /// dependants; they go back to the configured database. Failures of a changed
    /// config are forgotten. Returns whether any session was dropped.
    pub async fn reconcile(&self) -> bool {
        self.tokens.reconcile(|key| self.saved_command(key));
        self.failures()
            .retain(|id, failure| self.still_applies(id, failure));
        let mut dropped = Vec::new();
        let mut open = self.open.lock().await;
        open.retain(|id, o| {
            let keep = self.store.load(id).is_ok_and(|config| config == o.config);
            if !keep {
                dropped.push(id.clone());
            }
            keep
        });
        for id in &dropped {
            self.mark_closed(id);
        }
        drop(open);
        for id in &dropped {
            self.switched().remove(id);
            self.notify_closed(id);
        }
        !dropped.is_empty()
    }

    /// Children of a tree node.
    ///
    /// # Errors
    ///
    /// Invalid ids, unreadable files or failed metadata queries. A failed connect
    /// is not an error here: it becomes a message node next to the SQL files.
    pub async fn children(&self, node: &NodeRef) -> Result<Vec<TreeNode>, String> {
        match node {
            NodeRef::Connection { connection_id } => {
                self.connection_children(&parse_id(connection_id)?, Asking::User)
                    .await
            }
            NodeRef::Database {
                connection_id,
                database,
            } => {
                let id = parse_id(connection_id)?;
                if self.active_database(&id).as_deref() != Some(database.as_str()) {
                    return Ok(vec![message("switch to this database to browse it")]);
                }
                let session = self.session(connection_id).await?;
                self.schema_nodes(&id, &session, Asking::User).await
            }
            NodeRef::SqlFolder { connection_id } => {
                let id = parse_id(connection_id)?;
                let files = self.store.sql_files(&id).map_err(store_err)?;
                if files.is_empty() {
                    return Ok(vec![message("no SQL files yet")]);
                }
                Ok(files
                    .into_iter()
                    .map(|f| TreeNode::SqlFile {
                        connection_id: connection_id.clone(),
                        name: f.name,
                        path: f.path,
                    })
                    .collect())
            }
            NodeRef::Schema {
                connection_id,
                schema,
            } => {
                let session = self.session(connection_id).await?;
                let objects = SchemaObjects::load(&session, schema).await?;
                let groups: Vec<TreeNode> = GroupKind::ALL
                    .into_iter()
                    .filter_map(|group| {
                        let count = objects.nodes(connection_id, schema, group).len();
                        (count > 0).then(|| TreeNode::Group {
                            connection_id: connection_id.clone(),
                            schema: schema.clone(),
                            group,
                            count,
                        })
                    })
                    .collect();
                Ok(if groups.is_empty() {
                    vec![message("empty schema")]
                } else {
                    groups
                })
            }
            NodeRef::Group {
                connection_id,
                schema,
                group,
            } => {
                let session = self.session(connection_id).await?;
                let objects = SchemaObjects::load_group(&session, schema, *group).await?;
                Ok(objects.nodes(connection_id, schema, *group))
            }
            NodeRef::Relation {
                connection_id: id,
                schema: s,
                relation: r,
                relation_kind,
                indexable,
            } => Ok(relation_folders(id, s, r, *relation_kind, *indexable)),
            NodeRef::Folder {
                connection_id: id,
                schema: s,
                relation: r,
                folder,
            } => folder_children(&*self.session(id).await?, s, r, *folder).await,
        }
    }

    /// Children of a connection shown again because files changed: not an
    /// action of the user, so it asks for no password and runs no command.
    /// While one is needed, a message node says why there is no session.
    ///
    /// # Errors
    ///
    /// As [`children`](Self::children).
    pub async fn reload_children(&self, raw_id: &str) -> Result<Vec<TreeNode>, String> {
        self.connection_children(&parse_id(raw_id)?, Asking::Never)
            .await
    }

    /// The SQL folder, then the databases (PostgreSQL) or schemas (SQLite).
    async fn connection_children(
        &self,
        id: &ConnectionId,
        asking: Asking,
    ) -> Result<Vec<TreeNode>, String> {
        let count = self.store.sql_files(id).map_err(store_err)?.len();
        let mut nodes = vec![TreeNode::SqlFolder {
            connection_id: id.to_string(),
            count,
        }];
        match self.session_with(id.as_str(), asking).await {
            Ok(None) => nodes.push(match self.failure(id) {
                Some(text) => error_message(text),
                None => TreeNode::Message {
                    text: "not connected; refresh the connection to connect".to_owned(),
                    error: false,
                    incomplete: true,
                },
            }),
            Ok(Some(session)) => match session.databases().await.map_err(|e| e.0)? {
                Some(databases) => {
                    let active = self.active_database(id);
                    nodes.extend(databases.into_iter().map(|name| TreeNode::Database {
                        connection_id: id.to_string(),
                        active: active.as_deref() == Some(name.as_str()),
                        name,
                    }));
                }
                None => match self.schema_nodes(id, &session, asking).await {
                    Ok(schemas) => nodes.extend(schemas),
                    // Its connection was lost, and only the user may log in again.
                    Err(text) if asking == Asking::Never => {
                        nodes.push(error_message(text));
                    }
                    Err(text) => return Err(text),
                },
            },
            Err(text) => nodes.push(error_message(text)),
        }
        Ok(nodes)
    }

    /// The schemas of a session's database, the default one marked.
    async fn schema_nodes(
        &self,
        id: &ConnectionId,
        session: &Session,
        asking: Asking,
    ) -> Result<Vec<TreeNode>, String> {
        let schemas = session.schemas_as(asking).await.map_err(|e| e.0)?;
        let default = self.default_schema(id);
        Ok(schemas
            .into_iter()
            .map(|name| TreeNode::Schema {
                connection_id: id.to_string(),
                is_default: default.as_deref() == Some(name.as_str()),
                name,
            })
            .collect())
    }

    /// A connection's config for editing.
    ///
    /// # Errors
    ///
    /// Invalid id, missing or invalid config, or the keychain cannot be read.
    pub async fn details(&self, raw_id: &str) -> Result<ConnectionDetails, String> {
        let id = parse_id(raw_id)?;
        let config = self.store.load(&id).map_err(store_err)?;
        let account = secrets::account_for(&self.store.dir(&id));
        let store = Arc::clone(&self.secrets);
        let has_stored_password = blocking(move || store.get(&account).map(|s| s.is_some()))
            .await
            .unwrap_or(false);
        Ok(ConnectionDetails {
            id: id.to_string(),
            config,
            has_stored_password,
        })
    }

    /// Creates (`create = true`) or updates a connection and applies the password
    /// change. An open session is closed so the next use picks up the changes.
    ///
    /// # Errors
    ///
    /// Invalid id, the connection exists (create) or not (update), file or
    /// keychain errors.
    pub async fn save(
        &self,
        raw_id: &str,
        create: bool,
        config: &ConnectionConfig,
        password: PasswordChange,
    ) -> Result<(), String> {
        let id = parse_id(raw_id)?;
        if create {
            self.store.create(&id, config).map_err(store_err)?;
        } else {
            self.store.update(&id, config).map_err(store_err)?;
        }
        let account = secrets::account_for(&self.store.dir(&id));
        let store = Arc::clone(&self.secrets);
        match &password {
            PasswordChange::Keep => {}
            PasswordChange::Set(secret) => {
                let secret = secret.clone();
                blocking(move || store.set(&account, &secret))
                    .await
                    .map_err(|e| format!("saved, but the password could not be stored: {e}"))?;
            }
            PasswordChange::Clear | PasswordChange::Remember(_) => {
                blocking(move || store.delete(&account))
                    .await
                    .map_err(|e| format!("saved, but the password could not be removed: {e}"))?;
            }
        }
        // A typed password is only kept while the source still asks for one
        // (it is tied to its server anyway). Otherwise it would come before a
        // password just stored in the keychain.
        let prompt = config.engine.password() == Some(&PasswordSource::Prompt);
        match password {
            PasswordChange::Remember(secret) if prompt => {
                self.passwords.keep(&id, &server_of(config), secret);
            }
            _ if prompt => {}
            _ => self.passwords.forget(&id),
        }
        let source = self.token_source(&id, config);
        self.tokens.retain(&id, source.as_ref().map(|s| &s.key));
        // Saving goes back to the configured database (decision record 0029).
        self.switched().remove(&id);
        self.disconnect(raw_id).await
    }

    /// Deletes a connection's config and stored password (SQL files are kept);
    /// a password typed for it is forgotten and an open password dialog for it
    /// cancelled.
    ///
    /// # Errors
    ///
    /// Invalid id, missing connection, or file errors. Keychain errors are logged.
    pub async fn delete(&self, raw_id: &str) -> Result<(), String> {
        let id = parse_id(raw_id)?;
        self.disconnect(raw_id).await?;
        self.switched().remove(&id);
        self.passwords.forget(&id);
        self.passwords.cancel(&id);
        self.tokens.retain(&id, None);

        let account = secrets::account_for(&self.store.dir(&id));
        self.store.delete(&id).map_err(store_err)?;
        let store = Arc::clone(&self.secrets);
        if let Err(err) = blocking(move || store.delete(&account)).await {
            tracing::warn!(sensitive = %err, "could not remove the stored password of {id}");
        }
        Ok(())
    }

    /// Creates an empty SQL file in a connection's `sql/` directory and returns
    /// its path. Existing files are never overwritten.
    ///
    /// # Errors
    ///
    /// Invalid id or name, missing connection, existing file or I/O errors.
    pub fn new_sql_file(&self, raw_id: &str, raw_name: &str) -> Result<PathBuf, String> {
        let id = parse_id(raw_id)?;
        self.store.load(&id).map_err(store_err)?;
        let name = crate::files::sql_file_name(raw_name)?;
        let dir = self.store.sql_dir(&id);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join(&name);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!("{name} already exists")
                } else {
                    format!("{}: {e}", path.display())
                }
            })?;
        Ok(path)
    }

    /// The `sql/` directory of an existing connection (see [`crate::sql_files`]).
    ///
    /// # Errors
    ///
    /// Invalid id or missing connection.
    pub fn sql_dir(&self, raw_id: &str) -> Result<PathBuf, String> {
        let id = parse_id(raw_id)?;
        self.store.load(&id).map_err(store_err)?;
        Ok(self.store.sql_dir(&id))
    }

    /// Tests a (possibly unsaved) config. Without an explicit password, the
    /// configured source is used: an environment variable, the keychain entry
    /// of `raw_id` — the latter only while the tested config still points at the
    /// server it was stored for (see [`test_password`](Self::test_password)) —
    /// or, for source `prompt`, the password typed for that server, asking for
    /// one (again, if it is rejected) when needed. A password typed for a test
    /// cannot be saved in the keychain from the password dialog (the connection
    /// dialog saves the source), but it is kept in memory like any other. A
    /// password command runs, and its password is kept, as for a session.
    ///
    /// # Errors
    ///
    /// Why connecting failed, or that no password was given.
    pub async fn test(
        &self,
        raw_id: &str,
        config: &ConnectionConfig,
        password: Option<String>,
    ) -> Result<String, String> {
        let id = parse_id(raw_id)?;
        if let Some(source) = self.token_source(&id, config) {
            if self.saved_command(&source.key) {
                self.tokens.track(&source.key);
            }
            let target = self.target(&id, config, Credentials::Tokens(Arc::new(source)));
            return querymoon_db::driver::test_connection(&target)
                .await
                .map_err(|e| e.message);
        }
        let explicit = password.is_some();
        let mut password = match self.test_password(&id, config, password).await? {
            Password::Known(password) => password,
            Password::Ask => {
                let request = Self::password_request(&id, config, false, false);
                Some(self.passwords.ask(&id, request).await?)
            }
        };
        let prompt = config.engine.password() == Some(&PasswordSource::Prompt);
        loop {
            match querymoon_db::driver::test_connection(&self.target(&id, config, password.clone()))
                .await
            {
                Ok(version) => {
                    if let (true, Some(password)) = (prompt && !explicit, password) {
                        self.passwords.keep(&id, &server_of(config), password);
                    }
                    return Ok(version);
                }
                Err(err) if err.auth_failed && prompt && !explicit => {
                    self.passwords.forget(&id);
                    let request = Self::password_request(&id, config, password.is_some(), false);
                    password = Some(self.passwords.ask(&id, request).await?);
                }
                Err(err) => return Err(err.message),
            }
        }
    }

    /// The password a test of `config` connects with. The keychain password of
    /// `id` is only sent when the saved config of `id` has the same engine, host,
    /// port, database and user: the dialog may have changed the server, and a
    /// stored password must never go to a server it was not saved for. Otherwise
    /// the test needs an explicitly entered password (it connects without one).
    async fn test_password(
        &self,
        id: &ConnectionId,
        config: &ConnectionConfig,
        password: Option<String>,
    ) -> Result<Password, String> {
        if password.is_some() {
            return Ok(Password::Known(password));
        }
        if uses_keychain(config)
            && !self
                .store
                .load(id)
                .is_ok_and(|saved| same_server(&saved, config))
        {
            return Ok(Password::Known(None));
        }
        self.password_for(id, config).await
    }
}

/// Whether two configs connect to the same server as the same user (what a
/// stored password belongs to).
fn same_server(a: &ConnectionConfig, b: &ConnectionConfig) -> bool {
    match (&a.engine, &b.engine) {
        (Engine::Postgres(a), Engine::Postgres(b)) => {
            a.host == b.host && a.port == b.port && a.database == b.database && a.user == b.user
        }
        // MySQL's database is only the default one: the password belongs to
        // the server and user.
        (Engine::Mysql(a), Engine::Mysql(b)) => {
            a.host == b.host && a.port == b.port && a.user == b.user
        }
        (Engine::Sqlite(_), Engine::Sqlite(_)) => true,
        _ => false,
    }
}

/// The folders under a relation: Columns, Indexes if it can have any, and
/// Constraints and Triggers for tables.
fn relation_folders(
    connection_id: &str,
    schema: &str,
    relation: &str,
    relation_kind: RelationKind,
    indexable: bool,
) -> Vec<TreeNode> {
    let folders = [
        Some(FolderKind::Columns),
        indexable.then_some(FolderKind::Indexes),
        (relation_kind == RelationKind::Table).then_some(FolderKind::Constraints),
        (relation_kind == RelationKind::Table).then_some(FolderKind::Triggers),
    ];
    folders
        .into_iter()
        .flatten()
        .map(|folder| TreeNode::Folder {
            connection_id: connection_id.to_owned(),
            schema: schema.to_owned(),
            relation: relation.to_owned(),
            folder,
        })
        .collect()
}

/// The objects of a schema that its groups list.
#[derive(Default)]
struct SchemaObjects {
    relations: Vec<querymoon_db::driver::Relation>,
    routines: Vec<Routine>,
    sequences: Vec<Sequence>,
}

impl SchemaObjects {
    /// Everything (to count the groups).
    async fn load(session: &Session, schema: &str) -> Result<Self, String> {
        let (relations, routines, sequences) = tokio::try_join!(
            session.relations(schema),
            session.routines(schema),
            session.sequences(schema),
        )
        .map_err(|e| e.0)?;
        Ok(Self {
            relations,
            routines,
            sequences,
        })
    }

    /// Only what one group lists.
    async fn load_group(session: &Session, schema: &str, group: GroupKind) -> Result<Self, String> {
        let mut objects = Self::default();
        match group {
            GroupKind::Table | GroupKind::View => {
                objects.relations = session.relations(schema).await.map_err(|e| e.0)?;
            }
            GroupKind::Function | GroupKind::Procedure => {
                objects.routines = session.routines(schema).await.map_err(|e| e.0)?;
            }
            GroupKind::Sequence => {
                objects.sequences = session.sequences(schema).await.map_err(|e| e.0)?;
            }
        }
        Ok(objects)
    }

    /// The nodes of one group.
    fn nodes(&self, connection_id: &str, schema: &str, group: GroupKind) -> Vec<TreeNode> {
        let relations = |kind: RelationKind| {
            self.relations
                .iter()
                .filter(|r| r.kind == kind)
                .map(|r| TreeNode::Relation {
                    connection_id: connection_id.to_owned(),
                    schema: schema.to_owned(),
                    name: r.name.clone(),
                    relation_kind: r.kind,
                    indexable: r.indexable,
                    materialized: r.materialized,
                })
                .collect()
        };
        let routines = |kind: RoutineKind| {
            self.routines
                .iter()
                .filter(|r| r.kind == kind)
                .cloned()
                .map(TreeNode::Routine)
                .collect()
        };
        match group {
            GroupKind::Table => relations(RelationKind::Table),
            GroupKind::View => relations(RelationKind::View),
            GroupKind::Function => routines(RoutineKind::Function),
            GroupKind::Procedure => routines(RoutineKind::Procedure),
            GroupKind::Sequence => self
                .sequences
                .iter()
                .cloned()
                .map(TreeNode::Sequence)
                .collect(),
        }
    }
}

/// The columns, indexes, constraints or triggers of a relation.
async fn folder_children(
    session: &Session,
    schema: &str,
    relation: &str,
    folder: FolderKind,
) -> Result<Vec<TreeNode>, String> {
    match folder {
        FolderKind::Columns => {
            let columns = session.columns(schema, relation).await.map_err(|e| e.0)?;
            Ok(columns
                .into_iter()
                .map(|c| TreeNode::Column {
                    name: c.name,
                    data_type: c.data_type,
                    nullable: c.nullable,
                    primary_key: c.primary_key,
                    foreign_key: c.foreign_key,
                })
                .collect())
        }
        FolderKind::Indexes => {
            let indexes = session.indexes(schema, relation).await.map_err(|e| e.0)?;
            Ok(if indexes.is_empty() {
                vec![message("no indexes")]
            } else {
                indexes.into_iter().map(TreeNode::Index).collect()
            })
        }
        FolderKind::Constraints => {
            let constraints = session
                .constraints(schema, relation)
                .await
                .map_err(|e| e.0)?;
            Ok(if constraints.is_empty() {
                vec![message("no constraints")]
            } else {
                constraints.into_iter().map(TreeNode::Constraint).collect()
            })
        }
        FolderKind::Triggers => {
            let triggers = session.triggers(schema, relation).await.map_err(|e| e.0)?;
            Ok(if triggers.is_empty() {
                vec![message("no triggers")]
            } else {
                triggers.into_iter().map(TreeNode::Trigger).collect()
            })
        }
    }
}

fn message(text: &str) -> TreeNode {
    TreeNode::Message {
        text: text.to_owned(),
        error: false,
        incomplete: false,
    }
}

fn error_message(text: String) -> TreeNode {
    TreeNode::Message {
        text,
        error: true,
        incomplete: true,
    }
}

/// Whether the given password source stores the password in the keychain.
#[must_use]
pub fn uses_keychain(config: &ConnectionConfig) -> bool {
    config.engine.password() == Some(&PasswordSource::Keyring)
}

#[cfg(test)]
mod tests {
    use super::*;
    use querymoon_db::config::{MysqlConfig, PostgresConfig, SqliteConfig, SslMode};
    use querymoon_db::driver::ConstraintKind;
    use querymoon_db::secrets::MemorySecrets;

    struct Fixture {
        _dir: tempfile::TempDir,
        connections: Arc<Connections>,
        secrets: Arc<MemorySecrets>,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let connections = Arc::new(Connections::new(
            Store::new(dir.path()),
            dir.path().to_path_buf(),
            secrets.clone(),
            Arc::new(|var| (var == "TEST_PW").then(|| "from-env".to_owned())),
        ));
        Fixture {
            _dir: dir,
            connections,
            secrets,
        }
    }

    fn sqlite(path: &str) -> ConnectionConfig {
        ConnectionConfig {
            name: None,
            unfiltered_writes: querymoon_db::config::UnfilteredWrites::default(),
            engine: Engine::Sqlite(SqliteConfig { path: path.into() }),
        }
    }

    fn postgres(password: PasswordSource) -> ConnectionConfig {
        ConnectionConfig {
            name: Some("PG".into()),
            unfiltered_writes: querymoon_db::config::UnfilteredWrites::default(),
            engine: Engine::Postgres(PostgresConfig {
                host: "127.0.0.1".into(),
                port: 1,
                database: "d".into(),
                user: "u".into(),
                ssl_mode: SslMode::Disable,
                password,
                default_schema: None,
            }),
        }
    }

    fn mysql(password: PasswordSource) -> ConnectionConfig {
        ConnectionConfig {
            name: Some("My".into()),
            unfiltered_writes: querymoon_db::config::UnfilteredWrites::default(),
            engine: Engine::Mysql(MysqlConfig {
                host: "127.0.0.1".into(),
                port: 1,
                database: Some("shop".into()),
                user: "u".into(),
                ssl_mode: SslMode::Disable,
                password,
            }),
        }
    }

    #[tokio::test]
    async fn mysql_connections_use_the_server_password_and_default_database() {
        let f = fixture();
        let config = mysql(PasswordSource::Keyring);
        let id = create(&f, "my", &config);
        assert_eq!(server_of(&config), "u@127.0.0.1:1");
        assert!(asks_again(&config));
        assert!(uses_keychain(&config));
        assert!(!asks_again(&mysql(PasswordSource::None)));
        // The database is only the default: the password belongs to the server.
        let mut elsewhere = config.clone();
        if let Engine::Mysql(my) = &mut elsewhere.engine {
            my.database = None;
        }
        assert!(same_server(&config, &elsewhere));
        assert!(!same_server(&config, &postgres(PasswordSource::None)));
        let request = Connections::password_request(&id, &config, true, true);
        assert_eq!(request.target, "u@127.0.0.1:1/shop");
        assert!(request.can_save && request.save && request.wrong);
        let request = Connections::password_request(&id, &elsewhere, false, true);
        assert_eq!(request.target, "u@127.0.0.1:1");
        assert!(matches!(
            f.connections.target(&id, &config, Some("pw".to_owned())),
            ConnectTarget::Mysql {
                password: Credentials::Password(Some(_)),
                ..
            }
        ));
        assert!(matches!(
            f.connections
                .password_for(&id, &mysql(PasswordSource::Prompt))
                .await,
            Ok(Password::Ask)
        ));
        // No database level in the tree: its databases are the schemas.
        assert_eq!(f.connections.active_database(&id), None);
        // The default database is `database`, also set from the tree.
        assert_eq!(f.connections.default_schema(&id).as_deref(), Some("shop"));
        f.connections
            .set_default_schema("my", Some("sales".into()))
            .await
            .unwrap();
        let Engine::Mysql(my) = f.connections.store().load(&id).unwrap().engine else {
            panic!()
        };
        assert_eq!(my.database.as_deref(), Some("sales"));
        f.connections.set_default_schema("my", None).await.unwrap();
        assert_eq!(f.connections.default_schema(&id), None);
        // Saving a typed password for a prompt source keeps it in memory.
        let prompt = mysql(PasswordSource::Prompt);
        f.connections
            .save(
                "my",
                false,
                &prompt,
                PasswordChange::Remember("typed".into()),
            )
            .await
            .unwrap();
        assert_eq!(kept(&f, &id, &prompt).as_deref(), Some("typed"));
        // Saving in the keychain from the password dialog switches the source.
        f.connections
            .save_in_keychain(&id, prompt, "stored")
            .await
            .unwrap();
        assert_eq!(
            f.connections.store().load(&id).unwrap().engine.password(),
            Some(&PasswordSource::Keyring)
        );
    }

    /// Creates a SQLite connection `id` whose database has one table and one view.
    fn add_sqlite(f: &Fixture, id: &str) {
        f.connections
            .store
            .create(&ConnectionId::new(id).unwrap(), &sqlite("db.sqlite"))
            .unwrap();
        let path = f
            .connections
            .store
            .dir(&ConnectionId::new(id).unwrap())
            .join("db.sqlite");
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch(
            "create table users (id integer primary key, name text not null);
             create unique index users_name on users (name);
             create view names as select name from users;
             create trigger users_lower after insert on users
               begin update users set name = lower(name) where id = new.id; end;",
        )
        .unwrap();
    }

    /// The password of a source that does not ask.
    fn known(password: Password) -> Option<String> {
        match password {
            Password::Known(password) => password,
            Password::Ask => panic!("the source should not ask"),
        }
    }

    fn conn(id: &str) -> NodeRef {
        NodeRef::Connection {
            connection_id: id.into(),
        }
    }

    #[tokio::test]
    async fn default_schema_is_only_for_postgres_and_saved() {
        let f = fixture();
        add_sqlite(&f, "local");
        let err = f
            .connections
            .set_default_schema("local", Some("main".into()))
            .await
            .unwrap_err();
        assert!(err.contains("SQLite"), "{err}");
        // A PostgreSQL connection (not reachable): the setting is still saved.
        let id = ConnectionId::new("pg").unwrap();
        f.connections
            .store()
            .create(&id, &postgres(PasswordSource::None))
            .unwrap();
        f.connections
            .set_default_schema("pg", Some("shop".into()))
            .await
            .unwrap();
        let Engine::Postgres(pg) = f.connections.store().load(&id).unwrap().engine else {
            panic!()
        };
        assert_eq!(pg.default_schema.as_deref(), Some("shop"));
        assert_eq!(f.connections.default_schema(&id).as_deref(), Some("shop"));
        f.connections.set_default_schema("pg", None).await.unwrap();
        assert_eq!(f.connections.default_schema(&id), None);
        assert!(
            f.connections
                .set_default_schema("missing", None)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn lists_connections_with_labels_engines_and_errors() {
        let f = fixture();
        add_sqlite(&f, "local");
        f.connections
            .save(
                "pg",
                true,
                &postgres(PasswordSource::None),
                PasswordChange::Keep,
            )
            .await
            .unwrap();
        let bad = f.connections.store.root().join("broken");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("connection.toml"), "engine = \"oracle\"").unwrap();

        let list = f.connections.list().await.unwrap();
        let summary: Vec<_> = list
            .iter()
            .map(|c| (c.id.as_str(), c.label.as_str(), c.engine.as_deref()))
            .collect();
        assert_eq!(
            summary,
            [
                ("broken", "broken", None),
                ("local", "local", Some("sqlite")),
                ("pg", "PG", Some("postgres")),
            ]
        );
        assert!(list[0].config_error.as_ref().unwrap().contains("oracle"));
        assert!(
            list.iter()
                .all(|c| c.status == ConnectionStatus::Disconnected)
        );
    }

    #[tokio::test]
    async fn browses_a_sqlite_database() {
        let f = fixture();
        add_sqlite(&f, "local");
        let sql_dir = f
            .connections
            .store
            .sql_dir(&ConnectionId::new("local").unwrap());
        std::fs::write(sql_dir.join("report.sql"), "select 1").unwrap();

        let top = f.connections.children(&conn("local")).await.unwrap();
        assert_eq!(
            top,
            vec![
                TreeNode::SqlFolder {
                    connection_id: "local".into(),
                    count: 1
                },
                TreeNode::Schema {
                    connection_id: "local".into(),
                    name: "main".into(),
                    is_default: false,
                },
            ]
        );
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Connected
        );

        let files = f
            .connections
            .children(&NodeRef::SqlFolder {
                connection_id: "local".into(),
            })
            .await
            .unwrap();
        assert!(matches!(&files[0], TreeNode::SqlFile { name, .. } if name == "report.sql"));

        let groups = f
            .connections
            .children(&NodeRef::Schema {
                connection_id: "local".into(),
                schema: "main".into(),
            })
            .await
            .unwrap();
        assert_eq!(groups.len(), 2);
        assert!(matches!(
            groups[0],
            TreeNode::Group {
                group: GroupKind::Table,
                count: 1,
                ..
            }
        ));

        let views = f
            .connections
            .children(&NodeRef::Group {
                connection_id: "local".into(),
                schema: "main".into(),
                group: GroupKind::View,
            })
            .await
            .unwrap();
        assert!(matches!(
            &views[..],
            [TreeNode::Relation { name, indexable: false, materialized: false, .. }] if name == "names"
        ));
        let local = ConnectionId::new("local").unwrap();
        assert!(f.connections.is_connected(&local).await);
        f.connections.disconnect("local").await.unwrap();
        assert!(!f.connections.is_connected(&local).await);
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Disconnected
        );
    }

    #[tokio::test]
    async fn relations_have_column_index_constraint_and_trigger_folders() {
        let f = fixture();
        add_sqlite(&f, "local");
        let tables = f
            .connections
            .children(&NodeRef::Group {
                connection_id: "local".into(),
                schema: "main".into(),
                group: GroupKind::Table,
            })
            .await
            .unwrap();
        assert!(matches!(
            &tables[..],
            [TreeNode::Relation {
                indexable: true,
                ..
            }]
        ));

        let folder = |relation: &str, folder| TreeNode::Folder {
            connection_id: "local".into(),
            schema: "main".into(),
            relation: relation.into(),
            folder,
        };
        let relation = |relation: &str, relation_kind, indexable| NodeRef::Relation {
            connection_id: "local".into(),
            schema: "main".into(),
            relation: relation.into(),
            relation_kind,
            indexable,
        };
        assert_eq!(
            f.connections
                .children(&relation("users", RelationKind::Table, true))
                .await
                .unwrap(),
            vec![
                folder("users", FolderKind::Columns),
                folder("users", FolderKind::Indexes),
                folder("users", FolderKind::Constraints),
                folder("users", FolderKind::Triggers),
            ]
        );
        assert_eq!(
            f.connections
                .children(&relation("names", RelationKind::View, false))
                .await
                .unwrap(),
            vec![folder("names", FolderKind::Columns)]
        );

        let folder_ref = |relation: &str, folder| NodeRef::Folder {
            connection_id: "local".into(),
            schema: "main".into(),
            relation: relation.into(),
            folder,
        };
        let indexes = f
            .connections
            .children(&folder_ref("users", FolderKind::Indexes))
            .await
            .unwrap();
        assert!(
            matches!(&indexes[..], [TreeNode::Index(i)] if i.name == "users_name" && i.unique && i.columns == ["name"]),
            "{indexes:?}"
        );
        assert_eq!(
            f.connections
                .children(&folder_ref("names", FolderKind::Indexes))
                .await
                .unwrap(),
            vec![message("no indexes")]
        );

        let columns = f
            .connections
            .children(&folder_ref("users", FolderKind::Columns))
            .await
            .unwrap();
        assert_eq!(
            columns[0],
            TreeNode::Column {
                name: "id".into(),
                data_type: "integer".into(),
                nullable: true,
                primary_key: true,
                foreign_key: false,
            }
        );

        let constraints = f
            .connections
            .children(&folder_ref("users", FolderKind::Constraints))
            .await
            .unwrap();
        assert!(
            matches!(&constraints[..], [TreeNode::Constraint(c)] if c.kind == ConstraintKind::PrimaryKey && c.columns == ["id"]),
            "{constraints:?}"
        );
    }

    #[tokio::test]
    async fn tables_list_their_triggers() {
        let f = fixture();
        add_sqlite(&f, "local");
        let folder_ref = |relation: &str, folder| NodeRef::Folder {
            connection_id: "local".into(),
            schema: "main".into(),
            relation: relation.into(),
            folder,
        };
        let triggers = f
            .connections
            .children(&folder_ref("users", FolderKind::Triggers))
            .await
            .unwrap();
        assert!(
            matches!(&triggers[..], [TreeNode::Trigger(t)] if t.name == "users_lower" && t.timing == "after" && t.events == ["insert"]),
            "{triggers:?}"
        );
        rusqlite::Connection::open(
            f.connections
                .store
                .dir(&ConnectionId::new("local").unwrap())
                .join("db.sqlite"),
        )
        .unwrap()
        .execute_batch("drop trigger users_lower;")
        .unwrap();
        assert_eq!(
            f.connections
                .children(&folder_ref("users", FolderKind::Triggers))
                .await
                .unwrap(),
            vec![message("no triggers")]
        );
    }

    #[tokio::test]
    async fn foreign_keys_show_on_columns_and_as_constraints() {
        let f = fixture();
        add_sqlite(&f, "local");
        let path = f
            .connections
            .store
            .dir(&ConnectionId::new("local").unwrap())
            .join("db.sqlite");
        rusqlite::Connection::open(path)
            .unwrap()
            .execute_batch("create table posts (id integer, author int references users (id));")
            .unwrap();
        let folder_ref = |folder| NodeRef::Folder {
            connection_id: "local".into(),
            schema: "main".into(),
            relation: "posts".into(),
            folder,
        };
        let columns = f
            .connections
            .children(&folder_ref(FolderKind::Columns))
            .await
            .unwrap();
        assert!(
            matches!(&columns[..], [
                TreeNode::Column { foreign_key: false, .. },
                TreeNode::Column { foreign_key: true, name, .. },
            ] if name == "author"),
            "{columns:?}"
        );
        let constraints = f
            .connections
            .children(&folder_ref(FolderKind::Constraints))
            .await
            .unwrap();
        assert!(
            matches!(&constraints[..], [TreeNode::Constraint(c)]
                if c.kind == ConstraintKind::ForeignKey
                    && c.references.as_ref().is_some_and(|r| r.table == "users")),
            "{constraints:?}"
        );
        assert_eq!(
            f.connections
                .children(&NodeRef::Folder {
                    connection_id: "local".into(),
                    schema: "main".into(),
                    relation: "names".into(),
                    folder: FolderKind::Constraints,
                })
                .await
                .unwrap(),
            vec![message("no constraints")]
        );
    }

    #[tokio::test]
    async fn empty_folders_and_schemas_say_so() {
        let f = fixture();
        let id = ConnectionId::new("empty").unwrap();
        f.connections.store.create(&id, &sqlite("e.db")).unwrap();
        rusqlite::Connection::open(f.connections.store.dir(&id).join("e.db"))
            .unwrap()
            .execute_batch("create table t (x); drop table t;")
            .unwrap();
        let files = f
            .connections
            .children(&NodeRef::SqlFolder {
                connection_id: "empty".into(),
            })
            .await
            .unwrap();
        assert_eq!(files, vec![message("no SQL files yet")]);
        let groups = f
            .connections
            .children(&NodeRef::Schema {
                connection_id: "empty".into(),
                schema: "main".into(),
            })
            .await
            .unwrap();
        assert_eq!(groups, vec![message("empty schema")]);
    }

    #[tokio::test]
    async fn failed_connect_keeps_sql_files_and_reports_the_error() {
        let f = fixture();
        f.connections
            .save("missing", true, &sqlite("nope.db"), PasswordChange::Keep)
            .await
            .unwrap();
        let top = f.connections.children(&conn("missing")).await.unwrap();
        assert!(matches!(top[0], TreeNode::SqlFolder { .. }));
        assert!(
            matches!(&top[1], TreeNode::Message { error: true, text, .. } if text.contains("not found"))
        );
        let status = f.connections.list().await.unwrap()[0].status.clone();
        assert!(matches!(status, ConnectionStatus::Failed(m) if m.contains("not found")));
        // Disconnect clears the error.
        f.connections.disconnect("missing").await.unwrap();
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Disconnected
        );
    }

    #[tokio::test]
    async fn invalid_ids_are_rejected() {
        let f = fixture();
        assert!(f.connections.children(&conn("../etc")).await.is_err());
        assert!(f.connections.disconnect("a/b").await.is_err());
        assert!(f.connections.details("").await.is_err());
    }

    #[tokio::test]
    async fn save_applies_password_changes_and_details_report_them() {
        let f = fixture();
        let config = postgres(PasswordSource::Keyring);
        f.connections
            .save("pg", true, &config, PasswordChange::Set("pw".into()))
            .await
            .unwrap();
        let account =
            secrets::account_for(&f.connections.store.dir(&ConnectionId::new("pg").unwrap()));
        assert_eq!(f.secrets.get(&account), Ok(Some("pw".into())));
        let details = f.connections.details("pg").await.unwrap();
        assert!(details.has_stored_password);
        assert_eq!(details.config, config);

        f.connections
            .save("pg", false, &config, PasswordChange::Keep)
            .await
            .unwrap();
        assert_eq!(f.secrets.get(&account), Ok(Some("pw".into())));
        f.connections
            .save("pg", false, &config, PasswordChange::Clear)
            .await
            .unwrap();
        assert_eq!(f.secrets.get(&account), Ok(None));

        assert!(
            f.connections
                .save("pg", true, &config, PasswordChange::Keep)
                .await
                .unwrap_err()
                .contains("already exists")
        );
        assert!(
            f.connections
                .save("other", false, &config, PasswordChange::Keep)
                .await
                .unwrap_err()
                .contains("does not exist")
        );
    }

    #[tokio::test]
    async fn delete_removes_config_and_password() {
        let f = fixture();
        f.connections
            .save(
                "pg",
                true,
                &postgres(PasswordSource::Keyring),
                PasswordChange::Set("pw".into()),
            )
            .await
            .unwrap();
        let account =
            secrets::account_for(&f.connections.store.dir(&ConnectionId::new("pg").unwrap()));
        f.connections.delete("pg").await.unwrap();
        assert_eq!(f.connections.list().await.unwrap(), vec![]);
        assert_eq!(f.secrets.get(&account), Ok(None));
        assert!(f.connections.delete("pg").await.is_err());
    }

    #[tokio::test]
    async fn test_uses_given_or_configured_password() {
        let f = fixture();
        add_sqlite(&f, "local");
        let config = f
            .connections
            .store
            .load(&ConnectionId::new("local").unwrap())
            .unwrap();
        let version = f.connections.test("local", &config, None).await.unwrap();
        assert!(version.starts_with("SQLite"));

        // Env source resolves; the server (port 1) is unreachable either way.
        let err = f
            .connections
            .test("pg", &postgres(PasswordSource::Env("TEST_PW".into())), None)
            .await
            .unwrap_err();
        assert!(!err.contains("environment variable"), "{err}");
        let err = f
            .connections
            .test("pg", &postgres(PasswordSource::Env("NOPE".into())), None)
            .await
            .unwrap_err();
        assert!(err.contains("NOPE"), "{err}");
        let err = f
            .connections
            .test("pg", &postgres(PasswordSource::Keyring), Some("pw".into()))
            .await
            .unwrap_err();
        assert_ne!(err, "");
    }

    #[tokio::test]
    async fn stored_passwords_are_only_tested_against_their_own_server() {
        let f = fixture();
        let id = ConnectionId::new("pg").unwrap();
        let saved = postgres(PasswordSource::Keyring);
        f.connections
            .save("pg", true, &saved, PasswordChange::Set("s3cret".into()))
            .await
            .unwrap();
        let password = |config: ConnectionConfig, given: Option<&'static str>| {
            let connections = &f.connections;
            let id = id.clone();
            async move {
                known(
                    connections
                        .test_password(&id, &config, given.map(str::to_owned))
                        .await
                        .unwrap(),
                )
            }
        };
        let stored = Some("s3cret".to_owned());
        assert_eq!(password(saved.clone(), None).await, stored);
        // Fields that do not decide the server keep it.
        let mut renamed = saved.clone();
        renamed.name = Some("Other name".into());
        if let Engine::Postgres(pg) = &mut renamed.engine {
            pg.ssl_mode = SslMode::Require;
        }
        assert_eq!(password(renamed, None).await, stored);

        let changes: [fn(&mut PostgresConfig); 4] = [
            |pg| pg.host = "evil.example".into(),
            |pg| pg.port = 2,
            |pg| pg.database = "other".into(),
            |pg| pg.user = "other".into(),
        ];
        for change in changes {
            let mut moved = saved.clone();
            if let Engine::Postgres(pg) = &mut moved.engine {
                change(pg);
            }
            assert_eq!(password(moved.clone(), None).await, None);
            assert_eq!(
                password(moved, Some("typed")).await,
                Some("typed".to_owned())
            );
        }
        // A different engine, or an id without a saved config, never gets it.
        assert!(!same_server(&saved, &sqlite("db.sqlite")));
        assert!(same_server(&sqlite("a"), &sqlite("b")));
        let unsaved = f
            .connections
            .test_password(&ConnectionId::new("new").unwrap(), &saved, None)
            .await
            .unwrap();
        assert_eq!(known(unsaved), None);
        // Environment sources are not keychain secrets.
        assert_eq!(
            password(postgres(PasswordSource::Env("TEST_PW".into())), None).await,
            Some("from-env".to_owned())
        );
    }

    #[tokio::test]
    async fn a_saved_default_schema_is_cached_only_for_the_session_that_applied_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        rusqlite::Connection::open(&path).unwrap();
        let sqlite = ConnectTarget::Sqlite { path };
        let applied = Arc::new(Session::connect(&sqlite).await.unwrap());
        let replacement = Arc::new(Session::connect(&sqlite).await.unwrap());
        let id = ConnectionId::new("pg").unwrap();
        let mut entries = HashMap::from([(
            id.clone(),
            Open {
                config: postgres(PasswordSource::None),
                session: Arc::clone(&replacement),
            },
        )]);
        // Replaced meanwhile: the new session keeps its config.
        assert!(!cache_default_schema(
            &mut entries,
            &id,
            &applied,
            Some("shop".into())
        ));
        assert_eq!(configured_schema(&entries[&id].config), None);
        assert!(cache_default_schema(
            &mut entries,
            &id,
            &replacement,
            Some("shop".into())
        ));
        assert_eq!(
            configured_schema(&entries[&id].config).as_deref(),
            Some("shop")
        );
        // Closed meanwhile: nothing to keep in step.
        let other = ConnectionId::new("gone").unwrap();
        assert!(!cache_default_schema(&mut entries, &other, &applied, None));
    }

    #[tokio::test]
    async fn reconcile_drops_sessions_with_changed_configs() {
        let f = fixture();
        add_sqlite(&f, "local");
        f.connections.session("local").await.unwrap();
        assert!(!f.connections.reconcile().await);
        let id = ConnectionId::new("local").unwrap();
        let mut config = f.connections.store.load(&id).unwrap();
        config.name = Some("Renamed".into());
        f.connections.store.update(&id, &config).unwrap();
        assert!(f.connections.reconcile().await);
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Disconnected
        );
    }

    #[tokio::test]
    async fn dependants_are_told_when_a_connection_closes() {
        let f = fixture();
        let closed = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = Arc::clone(&closed);
        f.connections
            .on_closed(move |id| seen.lock().unwrap().push(id.to_string()));
        let take = || std::mem::take(&mut *closed.lock().unwrap());
        add_sqlite(&f, "a");
        add_sqlite(&f, "b");

        f.connections.disconnect("a").await.unwrap();
        assert_eq!(take(), ["a"]);
        f.connections
            .save("a", false, &sqlite("other.sqlite"), PasswordChange::Keep)
            .await
            .unwrap();
        assert_eq!(take(), ["a"]);
        f.connections.delete("a").await.unwrap();
        assert_eq!(take(), ["a"]);

        // On-disk changes: only sessions whose config changed close.
        f.connections.session("b").await.unwrap();
        assert!(!f.connections.reconcile().await);
        assert_eq!(take(), Vec::<String>::new());
        let id = ConnectionId::new("b").unwrap();
        f.connections
            .store
            .update(&id, &sqlite("moved.sqlite"))
            .unwrap();
        assert!(f.connections.reconcile().await);
        assert_eq!(take(), ["b"]);
    }

    #[tokio::test]
    async fn sessions_are_reused() {
        let f = fixture();
        add_sqlite(&f, "local");
        let a = f.connections.session("local").await.unwrap();
        let b = f.connections.session("local").await.unwrap();
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[tokio::test]
    async fn new_sql_files_are_created_but_never_overwritten() {
        let f = fixture();
        add_sqlite(&f, "local");
        let path = f.connections.new_sql_file("local", "report").unwrap();
        assert!(path.ends_with("connections/local/sql/report.sql"));
        assert!(path.is_file());
        assert!(
            f.connections
                .new_sql_file("local", "report.sql")
                .unwrap_err()
                .contains("already exists")
        );
        assert!(f.connections.new_sql_file("local", "a/b").is_err());
        assert!(
            f.connections
                .new_sql_file("missing", "x")
                .unwrap_err()
                .contains("does not exist")
        );
        // A missing sql/ directory is created.
        std::fs::remove_dir_all(
            f.connections
                .store
                .sql_dir(&ConnectionId::new("local").unwrap()),
        )
        .unwrap();
        assert!(
            f.connections
                .new_sql_file("local", "again")
                .unwrap()
                .is_file()
        );
        assert!(
            f.connections
                .sql_dir("local")
                .unwrap()
                .ends_with("connections/local/sql")
        );
        assert!(
            f.connections
                .sql_dir("missing")
                .unwrap_err()
                .contains("does not exist")
        );
    }

    #[test]
    fn picked_sqlite_paths_abbreviate_home() {
        let f = fixture();
        // The fixture's home is its temporary directory.
        let home = f.connections.home.clone();
        assert_eq!(
            f.connections.picked_sqlite_path(&home.join("data/app.db")),
            "~/data/app.db"
        );
        assert_eq!(
            f.connections
                .picked_sqlite_path(std::path::Path::new("/srv/app.db")),
            "/srv/app.db"
        );
    }

    #[test]
    fn keychain_usage() {
        assert!(uses_keychain(&postgres(PasswordSource::Keyring)));
        assert!(!uses_keychain(&postgres(PasswordSource::None)));
        assert!(!uses_keychain(&sqlite("x")));
    }

    #[test]
    fn wire_formats() {
        let node: NodeRef = serde_json::from_str(
            r#"{"kind":"group","connectionId":"a","schema":"s","group":"view"}"#,
        )
        .unwrap();
        assert_eq!(
            node,
            NodeRef::Group {
                connection_id: "a".into(),
                schema: "s".into(),
                group: GroupKind::View
            }
        );
        let json = serde_json::to_value(TreeNode::Routine(Routine {
            name: "f".into(),
            kind: RoutineKind::Procedure,
            arguments: "a int".into(),
            result: None,
        }))
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "routine", "name": "f", "routineKind": "procedure",
                "arguments": "a int", "result": null})
        );
        let node: NodeRef = serde_json::from_str(
            r#"{"kind":"relation","connectionId":"a","schema":"s","relation":"t","relationKind":"table"}"#,
        )
        .unwrap();
        assert!(matches!(
            node,
            NodeRef::Relation {
                relation_kind: RelationKind::Table,
                indexable: false,
                ..
            }
        ));
        let node: NodeRef = serde_json::from_str(
            r#"{"kind":"folder","connectionId":"a","schema":"s","relation":"t","folder":"indexes"}"#,
        )
        .unwrap();
        assert!(matches!(
            node,
            NodeRef::Folder {
                folder: FolderKind::Indexes,
                ..
            }
        ));
        let json = serde_json::to_value(TreeNode::Index(Index {
            name: "i".into(),
            columns: vec!["a".into()],
            unique: true,
            primary_key: false,
            constraint: false,
            method: Some("gin".into()),
            partial: false,
            predicate: None,
        }))
        .unwrap();
        assert_eq!(json["kind"], "index");
        assert_eq!(json["primaryKey"], false);
        assert_eq!(json["method"], "gin");
        let json = serde_json::to_value(TreeNode::Constraint(Constraint {
            name: Some("c".into()),
            kind: ConstraintKind::Check,
            columns: vec![],
            references: None,
            definition: Some("(x > 0)".into()),
        }))
        .unwrap();
        assert_eq!(json["kind"], "constraint");
        assert_eq!(json["constraintKind"], "check");
        let json = serde_json::to_value(TreeNode::SqlFolder {
            connection_id: "a".into(),
            count: 2,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "sqlFolder", "connectionId": "a", "count": 2})
        );
        let status = serde_json::to_value(ConnectionStatus::Failed("x".into())).unwrap();
        assert_eq!(
            status,
            serde_json::json!({"state": "failed", "message": "x"})
        );
        let change: PasswordChange =
            serde_json::from_str(r#"{"action":"set","value":"pw"}"#).unwrap();
        assert_eq!(change, PasswordChange::Set("pw".into()));
        let keep: PasswordChange = serde_json::from_str(r#"{"action":"keep"}"#).unwrap();
        assert_eq!(keep, PasswordChange::Keep);
    }

    type Seen = Arc<std::sync::Mutex<Vec<PasswordRequest>>>;

    /// Answers password requests in order with `answers` (`None`: cancel; no
    /// answer left: cancel), recording the requests.
    fn answering(connections: &Arc<Connections>, answers: Vec<Option<(&str, bool)>>) -> Seen {
        let seen: Seen = Arc::default();
        let answers: Vec<Option<PasswordAnswer>> = answers
            .into_iter()
            .map(|a| {
                a.map(|(password, save)| PasswordAnswer {
                    password: password.to_owned(),
                    save,
                })
            })
            .collect();
        let answers = Arc::new(std::sync::Mutex::new(answers.into_iter()));
        let weak = Arc::downgrade(connections);
        let record = Arc::clone(&seen);
        connections.on_password_request(Arc::new(move |request| {
            record.lock().unwrap().push(request.clone());
            let answer = answers.lock().unwrap().next().flatten();
            let weak = weak.clone();
            tokio::spawn(async move {
                if let Some(connections) = weak.upgrade() {
                    connections
                        .answer_password(request.request_id, answer)
                        .await
                        .unwrap();
                }
            });
        }));
        seen
    }

    /// Records password requests without answering them, so a connect stays
    /// in flight until the test answers.
    fn holding(connections: &Connections) -> Seen {
        let seen: Seen = Arc::default();
        let record = Arc::clone(&seen);
        connections.on_password_request(Arc::new(move |request| {
            record.lock().unwrap().push(request.clone());
        }));
        seen
    }

    /// Waits for the next held password request.
    async fn next_request(seen: &Seen) -> PasswordRequest {
        loop {
            if let Some(request) = seen.lock().unwrap().pop() {
                return request;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    /// Starts `session(id)` in the background; it waits in the password dialog.
    async fn connecting(
        f: &Fixture,
        seen: &Seen,
        id: &str,
    ) -> (
        tokio::task::JoinHandle<Result<Arc<Session>, String>>,
        PasswordRequest,
    ) {
        let connections = Arc::clone(&f.connections);
        let id = id.to_owned();
        let task = tokio::spawn(async move { connections.session(&id).await });
        (task, next_request(seen).await)
    }

    async fn answer(f: &Fixture, request: &PasswordRequest, password: &str) {
        let answer = PasswordAnswer {
            password: password.to_owned(),
            save: false,
        };
        f.connections
            .answer_password(request.request_id, Some(answer))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_failed_connect_does_not_outlive_a_disconnect() {
        let f = fixture();
        create(&f, "pg", &postgres(PasswordSource::Prompt));
        let seen = holding(&f.connections);
        let (task, request) = connecting(&f, &seen, "pg").await;
        f.connections.disconnect("pg").await.unwrap();
        // Nothing listens on port 1, but that failure belongs to the closed connect.
        answer(&f, &request, "typed").await;
        let err = task.await.unwrap().err();
        assert_eq!(err.as_deref(), Some(CLOSED_WHILE_CONNECTING));
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Disconnected
        );
        // Connecting again afterwards reports failures as usual.
        assert!(f.connections.session("pg").await.is_err());
        assert!(matches!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Failed(_)
        ));
    }

    #[tokio::test]
    async fn a_background_connect_closed_meanwhile_is_skipped_silently() {
        // A server that accepts but does not answer until the test lets it fail.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = postgres(PasswordSource::Env("TEST_PW".into()));
        if let Engine::Postgres(pg) = &mut config.engine {
            pg.port = listener.local_addr().unwrap().port();
        }
        let f = fixture();
        create(&f, "pg", &config);
        let connections = Arc::clone(&f.connections);
        let task = tokio::spawn(async move { connections.background_session("pg").await });
        let (stream, _) = listener.accept().await.unwrap();
        f.connections.disconnect("pg").await.unwrap();
        drop(stream);
        assert!(matches!(task.await.unwrap(), Ok(None)));
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Disconnected
        );
        // Without a close the same failure is reported.
        let connections = Arc::clone(&f.connections);
        let task = tokio::spawn(async move { connections.background_session("pg").await });
        drop(listener.accept().await.unwrap());
        assert!(task.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn a_connect_in_flight_does_not_outlive_a_switch_or_disconnect() {
        let Some((config, right)) = test_server(PasswordSource::Prompt) else {
            return;
        };
        let f = fixture();
        let id = create(&f, "pg", &config);
        let seen = holding(&f.connections);
        let (task, request) = connecting(&f, &seen, "pg").await;
        answer(&f, &request, &right).await;
        let home = task.await.unwrap().unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let other = format!("querymoon_inflight_{}_{nanos}", std::process::id());
        home.execute(&format!("create database {other}"), 10)
            .await
            .unwrap();
        f.connections.disconnect("pg").await.unwrap();
        f.connections.passwords.forget(&id);

        // Switched while connecting: the session for the old database is dropped,
        // the next use connects to the new one (with the password kept meanwhile).
        let (task, request) = connecting(&f, &seen, "pg").await;
        assert!(f.connections.switch_database("pg", &other).await.unwrap());
        answer(&f, &request, &right).await;
        let err = task.await.unwrap().err();
        assert_eq!(err.as_deref(), Some(CLOSED_WHILE_CONNECTING));
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Disconnected
        );
        let session = f.connections.session("pg").await.unwrap();
        let database = scalar(&session, "select current_database()").await;
        assert_eq!(database.as_deref(), Some(other.as_str()));
        drop(session);

        // Disconnected while connecting: stays disconnected.
        f.connections.disconnect("pg").await.unwrap();
        f.connections.passwords.forget(&id);
        let (task, request) = connecting(&f, &seen, "pg").await;
        f.connections.disconnect("pg").await.unwrap();
        answer(&f, &request, &right).await;
        let err = task.await.unwrap().err();
        assert_eq!(err.as_deref(), Some(CLOSED_WHILE_CONNECTING));
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Disconnected
        );
        home.execute(&format!("drop database {other} with (force)"), 10)
            .await
            .unwrap();
    }

    /// (wrong, can save, save ticked) of each request.
    fn requests(seen: &Seen) -> Vec<(bool, bool, bool)> {
        seen.lock()
            .unwrap()
            .iter()
            .map(|r| (r.wrong, r.can_save, r.save))
            .collect()
    }

    fn create(f: &Fixture, id: &str, config: &ConnectionConfig) -> ConnectionId {
        let id = ConnectionId::new(id).unwrap();
        f.connections.store().create(&id, config).unwrap();
        id
    }

    fn kept(f: &Fixture, id: &ConnectionId, config: &ConnectionConfig) -> Option<String> {
        f.connections.passwords.known(id, &server_of(config))
    }

    #[tokio::test]
    async fn prompt_passwords_are_asked_for_and_kept() {
        let f = fixture();
        let config = postgres(PasswordSource::Prompt);
        let id = create(&f, "pg", &config);
        let seen = answering(&f.connections, vec![Some(("typed", false))]);
        // Nothing listens on port 1: the typed password was used, connecting failed.
        let err = f.connections.session("pg").await.err().unwrap();
        assert!(!err.contains(NO_PASSWORD), "{err}");
        // Kept until restart: saving in the keychain is not offered.
        assert_eq!(requests(&seen), [(false, false, false)]);
        let request = seen.lock().unwrap()[0].clone();
        assert_eq!(request.label, "PG");
        assert_eq!(request.target, "u@127.0.0.1:1/d");
        assert_eq!(kept(&f, &id, &config).as_deref(), Some("typed"));
        // Kept: not asked again, also after disconnecting.
        f.connections.disconnect("pg").await.unwrap();
        assert!(f.connections.session("pg").await.is_err());
        assert!(f.connections.connect_separate(&id).await.is_err());
        assert_eq!(seen.lock().unwrap().len(), 1);
        // Not for another server.
        let mut moved = config.clone();
        if let Engine::Postgres(pg) = &mut moved.engine {
            pg.host = "elsewhere".into();
        }
        assert_eq!(kept(&f, &id, &moved), None);
    }

    #[tokio::test]
    async fn cancelling_the_dialog_fails_the_action() {
        let f = fixture();
        let id = create(&f, "pg", &postgres(PasswordSource::Prompt));
        let seen = answering(&f.connections, vec![None]);
        assert_eq!(
            f.connections.session("pg").await.err().as_deref(),
            Some(NO_PASSWORD)
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Failed(NO_PASSWORD.into())
        );
        // Exports fail the same way.
        let err = f.connections.connect_separate(&id).await.err();
        assert_eq!(err.as_deref(), Some(NO_PASSWORD));
    }

    #[tokio::test]
    async fn background_sessions_never_ask() {
        let f = fixture();
        create(&f, "pg", &postgres(PasswordSource::Prompt));
        let seen = answering(&f.connections, vec![]);
        assert!(matches!(
            f.connections.background_session("pg").await,
            Ok(None)
        ));
        assert_eq!(seen.lock().unwrap().len(), 0);
        // No failure is shown for it.
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Disconnected
        );
        // Other sources connect as usual (and fail here: nothing on port 1).
        create(&f, "env", &postgres(PasswordSource::Env("TEST_PW".into())));
        assert!(f.connections.background_session("env").await.is_err());
        // An open session is used.
        add_sqlite(&f, "local");
        f.connections.session("local").await.unwrap();
        assert!(matches!(
            f.connections.background_session("local").await,
            Ok(Some(_))
        ));
    }

    #[tokio::test]
    async fn answers_for_a_source_that_asks_are_never_saved() {
        let f = fixture();
        let id = ConnectionId::new("pg").unwrap();
        let dir = f.connections.store().dir(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = "# production\nname = \"PG\"\nengine = \"postgres\"\nhost = \"127.0.0.1\"\n\
                    port = 1\ndatabase = \"d\"\nuser = \"u\"\nssl_mode = \"disable\"\n\
                    password = \"prompt\"\n";
        std::fs::write(dir.join("connection.toml"), toml).unwrap();
        // Even an answer that asks to save is only kept in memory.
        let seen = answering(&f.connections, vec![Some(("typed", true))]);
        assert!(f.connections.session("pg").await.is_err());
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.join("connection.toml")).unwrap(),
            toml
        );
        let account = secrets::account_for(&dir);
        assert_eq!(f.secrets.get(&account), Ok(None));
        let config = f.connections.store().load(&id).unwrap();
        assert_eq!(kept(&f, &id, &config).as_deref(), Some("typed"));
    }

    #[tokio::test]
    async fn saving_with_a_remembered_password_keeps_it_in_memory() {
        let f = fixture();
        let config = postgres(PasswordSource::Prompt);
        let id = ConnectionId::new("pg").unwrap();
        f.connections
            .save(
                "pg",
                true,
                &config,
                PasswordChange::Remember("typed".into()),
            )
            .await
            .unwrap();
        assert_eq!(kept(&f, &id, &config).as_deref(), Some("typed"));
        // Never stored, and a stored one goes (nothing uses it).
        let account = secrets::account_for(&f.connections.store().dir(&id));
        assert_eq!(f.secrets.get(&account), Ok(None));
        f.secrets.set(&account, "old").unwrap();
        f.connections
            .save("pg", false, &config, PasswordChange::Remember("new".into()))
            .await
            .unwrap();
        assert_eq!(f.secrets.get(&account), Ok(None));
        assert_eq!(kept(&f, &id, &config).as_deref(), Some("new"));
        // Saving without one keeps what was typed; another source forgets it.
        f.connections
            .save("pg", false, &config, PasswordChange::Keep)
            .await
            .unwrap();
        assert_eq!(kept(&f, &id, &config).as_deref(), Some("new"));
        let keyring = postgres(PasswordSource::Keyring);
        f.connections
            .save("pg", false, &keyring, PasswordChange::Remember("x".into()))
            .await
            .unwrap();
        assert_eq!(kept(&f, &id, &keyring), None);
    }

    #[tokio::test]
    async fn answers_are_checked_and_unknown_requests_ignored() {
        let f = fixture();
        f.connections.answer_password(42, None).await.unwrap();
        assert_eq!(f.connections.password_requests(), Vec::new());
        // A request whose connection disappeared cannot be saved.
        let id = create(&f, "pg", &postgres(PasswordSource::Prompt));
        f.connections.on_password_request(Arc::new(|_| {}));
        let connections = Arc::clone(&f.connections);
        let waiting = tokio::spawn(async move { connections.session("pg").await });
        while f.connections.password_requests().is_empty() {
            tokio::task::yield_now().await;
        }
        let request = f.connections.password_requests()[0].clone();
        std::fs::remove_dir_all(f.connections.store().dir(&id)).unwrap();
        let answer = PasswordAnswer {
            password: "x".into(),
            save: true,
        };
        assert!(
            f.connections
                .answer_password(request.request_id, Some(answer))
                .await
                .is_err()
        );
        // Still open; cancelling ends it.
        assert_eq!(f.connections.password_requests().len(), 1);
        f.connections.passwords.cancel(&id);
        assert_eq!(waiting.await.unwrap().err().as_deref(), Some(NO_PASSWORD));
    }

    #[tokio::test]
    async fn deleting_or_changing_the_source_forgets_typed_passwords() {
        let f = fixture();
        let config = postgres(PasswordSource::Prompt);
        f.connections
            .save("pg", true, &config, PasswordChange::Keep)
            .await
            .unwrap();
        let id = ConnectionId::new("pg").unwrap();
        let server = server_of(&config);
        f.connections.passwords.keep(&id, &server, "typed".into());
        // Saving with the same source keeps it.
        f.connections
            .save("pg", false, &config, PasswordChange::Keep)
            .await
            .unwrap();
        assert_eq!(kept(&f, &id, &config).as_deref(), Some("typed"));
        // Another source drops it (it would come before the keychain).
        let keyring = postgres(PasswordSource::Keyring);
        f.connections
            .save("pg", false, &keyring, PasswordChange::Set("stored".into()))
            .await
            .unwrap();
        assert_eq!(kept(&f, &id, &config), None);
        assert_eq!(
            known(f.connections.password_for(&id, &keyring).await.unwrap()).as_deref(),
            Some("stored")
        );
        // Deleting forgets it.
        f.connections.passwords.keep(&id, &server, "typed".into());
        f.connections.delete("pg").await.unwrap();
        assert_eq!(kept(&f, &id, &config), None);
    }

    #[tokio::test]
    async fn tests_ask_for_prompt_passwords_without_saving() {
        let f = fixture();
        let config = postgres(PasswordSource::Prompt);
        let seen = answering(&f.connections, vec![None, Some(("typed", true))]);
        // Cancelled.
        let err = f.connections.test("new", &config, None).await.unwrap_err();
        assert_eq!(err, NO_PASSWORD);
        // Answered (nothing listens on port 1); a test cannot save to the keychain.
        let err = f.connections.test("new", &config, None).await.unwrap_err();
        assert_ne!(err, NO_PASSWORD);
        assert_eq!(
            requests(&seen),
            [(false, false, false), (false, false, false)]
        );
        let new_dir = f
            .connections
            .store()
            .dir(&ConnectionId::new("new").unwrap());
        assert_eq!(f.secrets.get(&secrets::account_for(&new_dir)), Ok(None));
        // An explicitly given password does not ask.
        assert!(
            f.connections
                .test("new", &config, Some("given".into()))
                .await
                .is_err()
        );
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    /// The PostgreSQL test server: a config with `source`, and the right password.
    fn test_server(source: PasswordSource) -> Option<(ConnectionConfig, String)> {
        let server = querymoon_testdb::postgres()?;
        let config = ConnectionConfig {
            name: None,
            unfiltered_writes: querymoon_db::config::UnfilteredWrites::default(),
            engine: Engine::Postgres(PostgresConfig {
                host: server.host,
                port: server.port,
                database: "postgres".into(),
                user: server.user.into(),
                ssl_mode: SslMode::Prefer,
                password: source,
                default_schema: None,
            }),
        };
        Some((config, server.password.into()))
    }

    /// The MySQL test server: a config with `source` and `database`, and the
    /// right password.
    fn mysql_server(
        source: PasswordSource,
        database: Option<&str>,
    ) -> Option<(ConnectionConfig, String)> {
        let server = querymoon_testdb::mysql()?;
        let config = ConnectionConfig {
            name: None,
            unfiltered_writes: querymoon_db::config::UnfilteredWrites::default(),
            engine: Engine::Mysql(MysqlConfig {
                host: server.host,
                port: server.port,
                database: database.map(str::to_owned),
                user: server.user.into(),
                ssl_mode: SslMode::Prefer,
                password: source,
            }),
        };
        Some((config, server.password.into()))
    }

    /// The groups of a MySQL database with a table and a procedure `p`.
    async fn assert_mysql_groups(f: &Fixture, database: &str) {
        let database = database.to_owned();
        // A schema lists the groups that have something in them.
        let groups = f
            .connections
            .children(&NodeRef::Schema {
                connection_id: "my".into(),
                schema: database.clone(),
            })
            .await
            .unwrap();
        let group = |group, count| TreeNode::Group {
            connection_id: "my".into(),
            schema: database.clone(),
            group,
            count,
        };
        assert_eq!(
            groups,
            [group(GroupKind::Table, 1), group(GroupKind::Procedure, 1)]
        );
        let procedures = f
            .connections
            .children(&NodeRef::Group {
                connection_id: "my".into(),
                schema: database.clone(),
                group: GroupKind::Procedure,
            })
            .await
            .unwrap();
        assert!(
            matches!(&procedures[..], [TreeNode::Routine(r)] if r.name == "p"),
            "{procedures:?}"
        );
    }

    #[tokio::test]
    async fn browses_a_mysql_server_and_asks_again_for_rejected_passwords() {
        let Some((config, right)) = mysql_server(PasswordSource::Prompt, None) else {
            return;
        };
        let f = fixture();
        let id = create(&f, "my", &config);
        let seen = answering(
            &f.connections,
            vec![Some(("wrong", false)), Some((&right, false))],
        );
        let database = format!("qm_app_{}", std::process::id());
        let session = f.connections.session("my").await.unwrap();
        // First asked, then told it was wrong (error 1045).
        assert_eq!(
            requests(&seen),
            [(false, false, false), (true, false, false)]
        );
        for sql in [
            format!("drop database if exists {database}"),
            format!("create database {database}"),
            format!("create table {database}.t (id int primary key)"),
            format!("create procedure {database}.p() begin end"),
        ] {
            session.execute(&sql, 1).await.unwrap();
        }
        f.connections
            .set_default_schema("my", Some(database.clone()))
            .await
            .unwrap();
        // Connection -> SQL folder and databases (the default one marked).
        let top = f.connections.children(&conn("my")).await.unwrap();
        assert!(matches!(top[0], TreeNode::SqlFolder { .. }));
        assert!(top.contains(&TreeNode::Schema {
            connection_id: "my".into(),
            name: database.clone(),
            is_default: true,
        }));
        assert_mysql_groups(&f, &database).await;
        let tables = f
            .connections
            .children(&NodeRef::Group {
                connection_id: "my".into(),
                schema: database.clone(),
                group: GroupKind::Table,
            })
            .await
            .unwrap();
        assert_eq!(tables.len(), 1);
        // The default database applies to the open session at once.
        assert!(session.execute("select id from t", 1).await.is_ok());
        // A database the server rejects is neither saved nor cached (#125).
        let missing = format!("{database}_missing");
        let err = f
            .connections
            .set_default_schema("my", Some(missing))
            .await
            .unwrap_err();
        assert!(err.contains("Unknown database"), "{err}");
        let Engine::Mysql(my) = f.connections.store().load(&id).unwrap().engine else {
            panic!()
        };
        assert_eq!(my.database.as_deref(), Some(database.as_str()));
        assert!(!f.connections.reconcile().await);
        assert!(session.execute("select id from t", 1).await.is_ok());
        // Accepted by the server but not saved: the session goes back.
        let file = f.connections.store().dir(&id).join("connection.toml");
        let writable = std::fs::metadata(&file).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&file, read_only).unwrap();
        let err = f
            .connections
            .set_default_schema("my", Some("mysql".into()))
            .await
            .unwrap_err();
        std::fs::set_permissions(&file, writable).unwrap();
        assert!(err.contains("connection.toml"), "{err}");
        assert_eq!(f.connections.default_schema(&id), Some(database.clone()));
        assert!(!f.connections.reconcile().await);
        assert!(session.execute("select id from t", 1).await.is_ok());
        assert_eq!(kept(&f, &id, &config), Some(right.clone()));
        session
            .execute(&format!("drop database {database}"), 1)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn rejected_passwords_are_asked_for_again() {
        let Some((config, right)) = test_server(PasswordSource::Prompt) else {
            return;
        };
        let f = fixture();
        let id = create(&f, "pg", &config);
        let seen = answering(
            &f.connections,
            vec![Some(("wrong", false)), Some((&right, false))],
        );
        f.connections.session("pg").await.unwrap();
        // First asked, then told it was wrong.
        assert_eq!(
            requests(&seen),
            [(false, false, false), (true, false, false)]
        );
        assert_eq!(kept(&f, &id, &config), Some(right.clone()));
        // A wrong password that is cancelled fails with "no password given".
        f.connections.disconnect("pg").await.unwrap();
        f.connections
            .passwords
            .keep(&id, &server_of(&config), "stale".into());
        let seen = answering(&f.connections, vec![None]);
        assert_eq!(
            f.connections.session("pg").await.err().as_deref(),
            Some(NO_PASSWORD)
        );
        assert_eq!(requests(&seen), [(true, false, false)]);
        assert_eq!(kept(&f, &id, &config), None);
        // Background work does not ask: the error stays.
        f.connections
            .passwords
            .keep(&id, &server_of(&config), "stale".into());
        let err = f.connections.background_session("pg").await.err().unwrap();
        assert!(err.contains("password"), "{err}");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn rejected_keychain_passwords_update_the_keychain() {
        let Some((config, right)) = test_server(PasswordSource::Keyring) else {
            return;
        };
        let f = fixture();
        f.connections
            .save("pg", true, &config, PasswordChange::Set("outdated".into()))
            .await
            .unwrap();
        let seen = answering(&f.connections, vec![Some((&right, true))]);
        f.connections.session("pg").await.unwrap();
        // Told it was wrong, with "Save in keychain" ticked.
        assert_eq!(requests(&seen), [(true, true, true)]);
        let account =
            secrets::account_for(&f.connections.store().dir(&ConnectionId::new("pg").unwrap()));
        assert_eq!(f.secrets.get(&account), Ok(Some(right.clone())));
        // Environment variables keep the plain error.
        let (env, _) = test_server(PasswordSource::Env("TEST_PW".into())).unwrap();
        f.connections
            .save("env", true, &env, PasswordChange::Keep)
            .await
            .unwrap();
        let err = f.connections.session("env").await.err().unwrap();
        assert!(err.contains("password authentication failed"), "{err}");
        assert_eq!(seen.lock().unwrap().len(), 1);
        // A test of a prompt password that is rejected asks again.
        let (prompt, _) = test_server(PasswordSource::Prompt).unwrap();
        let seen = answering(
            &f.connections,
            vec![Some(("wrong", false)), Some((&right, false))],
        );
        let version = f.connections.test("other", &prompt, None).await.unwrap();
        assert!(version.starts_with("PostgreSQL"), "{version}");
        assert_eq!(
            requests(&seen),
            [(false, false, false), (true, false, false)]
        );
    }

    #[tokio::test]
    async fn switched_databases_last_until_saved_or_changed_on_disk() {
        let f = fixture();
        let closed = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = Arc::clone(&closed);
        f.connections
            .on_closed(move |id| seen.lock().unwrap().push(id.to_string()));
        let take = || std::mem::take(&mut *closed.lock().unwrap());
        add_sqlite(&f, "local");
        let id = create(&f, "pg", &postgres(PasswordSource::None));
        let active = || f.connections.active_database(&id);
        assert_eq!(active().as_deref(), Some("d"));
        let local = ConnectionId::new("local").unwrap();
        assert_eq!(f.connections.active_database(&local), None);
        let missing = ConnectionId::new("missing").unwrap();
        assert_eq!(f.connections.active_database(&missing), None);

        // Rejected: SQLite, no name, unknown connections.
        let err = f
            .connections
            .switch_database("local", "x")
            .await
            .unwrap_err();
        assert!(err.contains("only PostgreSQL"), "{err}");
        assert!(f.connections.switch_database("pg", "").await.is_err());
        assert!(f.connections.switch_database("missing", "x").await.is_err());
        assert_eq!(take(), Vec::<String>::new());

        // Switching closes the session; the same database again does nothing.
        assert!(f.connections.switch_database("pg", "shop").await.unwrap());
        assert_eq!(take(), ["pg"]);
        assert_eq!(active().as_deref(), Some("shop"));
        assert!(!f.connections.switch_database("pg", "shop").await.unwrap());
        assert_eq!(take(), Vec::<String>::new());
        // The password dialog names the database connected to.
        let config = f
            .connections
            .active_config(&id, postgres(PasswordSource::None));
        let request = Connections::password_request(&id, &config, false, true);
        assert_eq!(request.target, "u@127.0.0.1:1/shop");
        // Only the active database expands.
        let other = f
            .connections
            .children(&NodeRef::Database {
                connection_id: "pg".into(),
                database: "d".into(),
            })
            .await
            .unwrap();
        assert!(matches!(
            &other[..],
            [TreeNode::Message { error: false, .. }]
        ));

        // A disconnect keeps it; back to the configured database drops it.
        f.connections.disconnect("pg").await.unwrap();
        assert_eq!(active().as_deref(), Some("shop"));
        assert!(f.connections.switch_database("pg", "d").await.unwrap());
        assert!(f.connections.switched().is_empty());
        take();

        // Saving the connection goes back to the configured database.
        f.connections.switch_database("pg", "shop").await.unwrap();
        f.connections
            .save(
                "pg",
                false,
                &postgres(PasswordSource::None),
                PasswordChange::Keep,
            )
            .await
            .unwrap();
        assert_eq!(active().as_deref(), Some("d"));
        // So does deleting it.
        f.connections.switch_database("pg", "shop").await.unwrap();
        f.connections.delete("pg").await.unwrap();
        assert!(f.connections.switched().is_empty());

        // Changes on disk: only another server, user or database drops it.
        let id = create(&f, "pg", &postgres(PasswordSource::None));
        f.connections.switch_database("pg", "shop").await.unwrap();
        f.connections
            .set_default_schema("pg", Some("sales".into()))
            .await
            .unwrap();
        let mut renamed = f.connections.store.load(&id).unwrap();
        renamed.name = Some("Renamed".into());
        f.connections.store.update(&id, &renamed).unwrap();
        assert_eq!(active().as_deref(), Some("shop"));
        let mut moved = renamed.clone();
        if let Engine::Postgres(pg) = &mut moved.engine {
            pg.database = "elsewhere".into();
        }
        f.connections.store.update(&id, &moved).unwrap();
        assert_eq!(active().as_deref(), Some("elsewhere"));
        assert!(f.connections.switched().is_empty());
    }

    #[tokio::test]
    async fn reconciling_a_changed_config_drops_the_switch() {
        let f = fixture();
        add_sqlite(&f, "local");
        let id = ConnectionId::new("local").unwrap();
        f.connections.session("local").await.unwrap();
        // Not reachable for SQLite through the API: set it directly.
        f.connections.switched().insert(
            id.clone(),
            SwitchedDatabase {
                database: "x".into(),
                base: sqlite("db.sqlite"),
            },
        );
        f.connections
            .store
            .update(&id, &sqlite("moved.sqlite"))
            .unwrap();
        assert!(f.connections.reconcile().await);
        assert!(f.connections.switched().is_empty());
    }

    #[test]
    fn database_nodes_on_the_wire() {
        let node: NodeRef =
            serde_json::from_str(r#"{"kind":"database","connectionId":"a","database":"shop"}"#)
                .unwrap();
        assert_eq!(
            node,
            NodeRef::Database {
                connection_id: "a".into(),
                database: "shop".into()
            }
        );
        let json = serde_json::to_value(TreeNode::Database {
            connection_id: "a".into(),
            name: "shop".into(),
            active: true,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "database", "connectionId": "a", "name": "shop", "active": true})
        );
    }

    /// The first value a statement returns.
    async fn scalar(session: &Session, sql: &str) -> Option<String> {
        match session.execute(sql, 10).await.unwrap() {
            querymoon_db::driver::Outcome::Rows { page, .. } => page.rows[0][0].clone(),
            other @ querymoon_db::driver::Outcome::Done { .. } => {
                panic!("rows expected: {other:?}")
            }
        }
    }

    #[tokio::test]
    async fn switches_to_another_database_of_the_server() {
        let Some((config, right)) = test_server(PasswordSource::Prompt) else {
            return;
        };
        let Engine::Postgres(pg) = &config.engine else {
            unreachable!()
        };
        let home = pg.database.clone();
        let f = fixture();
        let id = create(&f, "pg", &config);
        let seen = answering(&f.connections, vec![Some((&right, false))]);
        let session = f.connections.session("pg").await.unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let other = format!("querymoon_switch_{}_{nanos}", std::process::id());
        session
            .execute(&format!("create database {other}"), 10)
            .await
            .unwrap();

        // The databases are the level above the schemas; the configured one is active.
        let nodes = f.connections.children(&conn("pg")).await.unwrap();
        let databases: Vec<(&str, bool)> = nodes
            .iter()
            .filter_map(|n| match n {
                TreeNode::Database { name, active, .. } => Some((name.as_str(), *active)),
                _ => None,
            })
            .collect();
        assert!(databases.contains(&(home.as_str(), true)), "{databases:?}");
        assert!(
            databases.contains(&(other.as_str(), false)),
            "{databases:?}"
        );
        assert!(!databases.iter().any(|(d, _)| d.starts_with("template")));
        assert!(!nodes.iter().any(|n| matches!(n, TreeNode::Schema { .. })));

        // Switching reconnects to the other database without asking again.
        assert!(f.connections.switch_database("pg", &other).await.unwrap());
        let schemas = f
            .connections
            .children(&NodeRef::Database {
                connection_id: "pg".into(),
                database: other.clone(),
            })
            .await
            .unwrap();
        assert!(
            schemas
                .iter()
                .any(|n| matches!(n, TreeNode::Schema { name, .. } if name == "public")),
            "{schemas:?}"
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        let current = f.connections.session("pg").await.unwrap();
        let database = scalar(&current, "select current_database()").await;
        assert_eq!(database.as_deref(), Some(other.as_str()));
        // Exports use the switched database too.
        let separate = f.connections.connect_separate(&id).await.unwrap();
        let database = scalar(&separate, "select current_database()").await;
        assert_eq!(database.as_deref(), Some(other.as_str()));

        drop((current, separate));
        f.connections.switch_database("pg", &home).await.unwrap();
        session
            .execute(&format!("drop database {other} with (force)"), 10)
            .await
            .unwrap();
    }

    fn approve_commands(connections: &Arc<Connections>) {
        let weak = Arc::downgrade(connections);
        connections.on_password_command(Arc::new(move |event| {
            if let crate::tokens::PasswordCommandEvent::Started(run) = event
                && run.needs_approval
            {
                weak.upgrade().unwrap().approve_password_command(run.run_id);
            }
        }));
    }

    #[tokio::test]
    async fn changing_the_file_during_approval_discards_the_login() {
        let f = fixture();
        let Some((config, password)) = test_server(token_command()) else {
            return;
        };
        let id = create(&f, "pg", &config);
        std::fs::write(f.connections.store().dir(&id).join("token"), password).unwrap();
        let connections = Arc::clone(&f.connections);
        let login = tokio::spawn(async move { connections.session("pg").await });
        while f.connections.password_commands().is_empty() {
            tokio::task::yield_now().await;
        }
        f.connections
            .store()
            .update(&id, &postgres(PasswordSource::None))
            .unwrap();
        f.connections.approve_password_command(1);
        assert_eq!(
            login.await.unwrap().err().as_deref(),
            Some(CLOSED_WHILE_CONNECTING)
        );
        assert!(!f.connections.is_connected(&id).await);
    }

    /// Puts a proxy before the server of `config` that holds back the first
    /// connection: the receiver says when it arrived, the sender lets it go on.
    async fn slow_server(
        config: &mut ConnectionConfig,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let Engine::Postgres(pg) = &mut config.engine else {
            panic!("a PostgreSQL connection expected");
        };
        let server = (pg.host.clone(), pg.port);
        pg.host = "127.0.0.1".into();
        pg.port = listener.local_addr().unwrap().port();
        let (arrived, waiting) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let mut hold = Some((arrived, released));
            loop {
                let (mut client, _) = listener.accept().await.unwrap();
                if let Some((arrived, released)) = hold.take() {
                    arrived.send(()).unwrap();
                    released.await.unwrap();
                }
                let mut server = tokio::net::TcpStream::connect(&server).await.unwrap();
                tokio::spawn(async move {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                });
            }
        });
        (waiting, release)
    }

    #[tokio::test]
    async fn a_slow_login_is_discarded_when_the_file_changed_meanwhile() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum By {
            User,
            Background,
            Export,
        }
        for by in [By::User, By::Background, By::Export] {
            let Some((mut old, password)) = test_server(PasswordSource::Prompt) else {
                return;
            };
            let (arrived, release) = slow_server(&mut old).await;
            let f = fixture();
            let id = create(&f, "pg", &old);
            f.connections
                .passwords
                .keep(&id, &server_of(&old), password);
            let connections = Arc::clone(&f.connections);
            // The default schema of the session, `None` without a session.
            let login = tokio::spawn(async move {
                let session = match by {
                    By::User => connections.session("pg").await.map(Some),
                    By::Background => connections.background_session("pg").await,
                    By::Export => connections
                        .connect_separate(&id_pg())
                        .await
                        .map(|session| Some(Arc::new(session))),
                }?;
                Ok::<_, String>(match session {
                    Some(session) => scalar(&session, "select current_schema()").await,
                    None => None,
                })
            });
            arrived.await.unwrap();
            // Like an edit of the file; nothing else on the shared server sees it.
            f.connections
                .store()
                .set_default_schema(&id, Some("information_schema"))
                .unwrap();
            // The watcher finds no session to drop yet.
            assert!(!f.connections.reconcile().await);
            release.send(()).unwrap();
            let expected = match by {
                By::Background => Ok(None),
                By::User | By::Export => Err(CLOSED_WHILE_CONNECTING.to_owned()),
            };
            assert_eq!(login.await.unwrap(), expected, "{by:?}");
            assert_eq!(
                f.connections.list().await.unwrap()[0].status,
                ConnectionStatus::Disconnected,
                "{by:?}"
            );
            // The next one uses the new configuration.
            let session = f.connections.session("pg").await.unwrap();
            let schema = scalar(&session, "select current_schema()").await;
            assert_eq!(schema.as_deref(), Some("information_schema"), "{by:?}");
        }
    }

    #[tokio::test]
    async fn a_command_cancelled_by_a_changed_file_is_no_failure() {
        let f = fixture();
        let command =
            |arg: &str| postgres(PasswordSource::Command(vec!["echo".into(), arg.into()]));
        let id = create(&f, "pg", &command("old"));
        let connections = Arc::clone(&f.connections);
        let login = tokio::spawn(async move { connections.session("pg").await });
        while f.connections.password_commands().is_empty() {
            tokio::task::yield_now().await;
        }
        f.connections.store().update(&id, &command("new")).unwrap();
        f.connections.reconcile().await;
        assert_eq!(
            login.await.unwrap().err().as_deref(),
            Some(CLOSED_WHILE_CONNECTING)
        );
        let status = f.connections.list().await.unwrap()[0].status.clone();
        assert_eq!(status, ConnectionStatus::Disconnected);
    }

    /// A command that counts its runs and prints the file `token`, both in the
    /// connection's directory.
    fn token_command() -> PasswordSource {
        let command = ["sh", "-c", "echo >> runs; cat token"];
        PasswordSource::Command(command.map(str::to_owned).to_vec())
    }

    fn set_user(config: &mut ConnectionConfig, name: &str) {
        if let Engine::Postgres(pg) = &mut config.engine {
            name.clone_into(&mut pg.user);
        }
    }

    #[tokio::test]
    async fn password_commands_give_tokens_until_the_server_rejects_them() {
        let Some((mut config, right)) = test_server(token_command()) else {
            return;
        };
        let f = fixture();
        approve_commands(&f.connections);
        let seen = answering(&f.connections, vec![]);
        let (admin, _) = test_server(PasswordSource::Prompt).unwrap();
        let admin = Session::connect(&f.connections.target(
            &ConnectionId::new("admin").unwrap(),
            &admin,
            Some(right),
        ))
        .await
        .unwrap();
        let role = format!("querymoon_token_{}", std::process::id());
        set_user(&mut config, &role);
        let id = create(&f, "pg", &config);
        let dir = f.connections.store().dir(&id);
        let server = async |sql: &str, token: &str| {
            let sql = format!("{sql} role {role} login password '{token}'");
            admin.execute(&sql, 1).await.unwrap();
        };
        let prints = |token: &str| std::fs::write(dir.join("token"), token).unwrap();
        let runs = || std::fs::read_to_string(dir.join("runs")).map_or(0, |s| s.lines().count());
        server("create", "t1").await;
        prints("t1\n");

        // Background work waits, without a failure to show.
        let background = f.connections.background_session("pg").await;
        assert!(matches!(background, Ok(None)));
        let status = f.connections.list().await.unwrap()[0].status.clone();
        assert_eq!((runs(), status), (0, ConnectionStatus::Disconnected));

        // Actions at the same time share one run.
        let (a, b) = tokio::join!(
            f.connections.session("pg"),
            f.connections.connect_separate(&id)
        );
        let session = a.unwrap();
        b.unwrap();
        assert_eq!(runs(), 1);

        // The open session gets a new token when its first one expired.
        server("alter", "t2").await;
        prints("t2");
        session.prepare_execution().await.unwrap();
        assert_eq!(runs(), 2);

        // Kept after disconnecting, also for background work and tests.
        f.connections.disconnect("pg").await.unwrap();
        let background = f.connections.background_session("pg").await;
        assert!(matches!(background, Ok(Some(_))));
        f.connections.test("pg", &config, None).await.unwrap();
        assert_eq!(runs(), 2);

        // Expired for background work: it waits again.
        f.connections.disconnect("pg").await.unwrap();
        server("alter", "t3").await;
        let background = f.connections.background_session("pg").await;
        assert!(matches!(background, Ok(None)));
        assert_eq!(runs(), 2);

        // Rejected twice: the server's error, no password dialog.
        let err = f.connections.session("pg").await.err().unwrap();
        assert!(err.contains("password authentication failed"), "{err}");
        assert_eq!(runs(), 4);
        assert_eq!(seen.lock().unwrap().len(), 0);
        admin
            .execute(&format!("drop role {role}"), 1)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn password_commands_can_be_cancelled_and_end_with_the_connection() {
        let f = fixture();
        let slow = ["sh", "-c", "sleep 60"].map(str::to_owned).to_vec();
        let config = postgres(PasswordSource::Command(slow));
        let id = create(&f, "pg", &config);
        let events = Arc::new(std::sync::Mutex::new(0));
        let count = Arc::clone(&events);
        f.connections
            .on_password_command(Arc::new(move |_| *count.lock().unwrap() += 1));
        for delete in [false, true] {
            let connections = Arc::clone(&f.connections);
            let waiting = tokio::spawn(async move { connections.connect_separate(&id_pg()).await });
            let running = loop {
                if let Some(running) = f.connections.password_commands().pop() {
                    break running;
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            };
            assert_eq!(running.label, "PG");
            if delete {
                f.connections.delete(id.as_str()).await.unwrap();
            } else {
                f.connections.cancel_password_command(running.run_id);
            }
            let err = waiting.await.unwrap().err();
            assert_eq!(err.as_deref(), Some(crate::tokens::CANCELLED));
        }
        assert_eq!(*events.lock().unwrap(), 4);
        f.connections.end_password_commands().await;
    }

    #[tokio::test]
    async fn reloading_changed_files_runs_no_password_command() {
        let f = fixture();
        approve_commands(&f.connections);
        let command = ["sh", "-c", "echo >> runs; echo expired >&2; exit 1"];
        let config = postgres(PasswordSource::Command(command.map(str::to_owned).to_vec()));
        let id = create(&f, "pg", &config);
        let runs = || std::fs::read_to_string(f.connections.store().dir(&id).join("runs"));
        let shown = async || match f.connections.reload_children("pg").await.unwrap().pop() {
            Some(TreeNode::Message {
                text,
                error,
                incomplete,
            }) => {
                assert!(incomplete);
                (text, error)
            }
            other => panic!("a message expected: {other:?}"),
        };
        let (text, error) = shown().await;
        assert!(text.contains("not connected") && !error, "{text}");
        assert!(runs().is_err());
        // Expanding runs it; its failure stays without running it again.
        f.connections.children(&conn("pg")).await.unwrap();
        let (text, error) = shown().await;
        assert!(text.ends_with(": expired") && error, "{text}");
        assert_eq!(runs().unwrap(), "\n");
        // Other sources connect as before.
        add_sqlite(&f, "local");
        assert!(f.connections.reload_children("local").await.unwrap().len() > 1);
        assert!(
            f.connections
                .is_connected(&ConnectionId::new("local").unwrap())
                .await
        );
    }

    #[tokio::test]
    async fn a_failure_is_only_shown_for_the_configuration_that_failed() {
        let f = fixture();
        approve_commands(&f.connections);
        let command = |text: &str| {
            let script = format!("echo >> runs; echo {text} >&2; exit 1");
            let command = ["sh", "-c", &script].map(str::to_owned);
            postgres(PasswordSource::Command(command.to_vec()))
        };
        let id = create(&f, "pg", &command("expired"));
        let dir = f.connections.store().dir(&id);
        let runs = || std::fs::read_to_string(dir.join("runs")).unwrap().len();
        // What the watcher and then the frontend do: the tree's note and the status.
        let reload = async || {
            f.connections.reconcile().await;
            let note = match f.connections.reload_children("pg").await.unwrap().pop() {
                Some(TreeNode::Message { text, error, .. }) => (text, error),
                other => panic!("a message expected: {other:?}"),
            };
            let status = f.connections.list().await.unwrap()[0].status.clone();
            match &status {
                ConnectionStatus::Failed(message) => assert_eq!(note, (message.clone(), true)),
                _ => assert!(note.0.contains("not connected") && !note.1, "{note:?}"),
            }
            status
        };
        let failed = |status: ConnectionStatus, text: &str| match status {
            ConnectionStatus::Failed(message) => assert!(message.contains(text), "{message}"),
            other => panic!("a failure expected: {other:?}"),
        };

        f.connections.children(&conn("pg")).await.unwrap();
        // Other files, or the same configuration written again, change nothing.
        std::fs::write(dir.join("token"), "x").unwrap();
        f.connections
            .store()
            .update(&id, &command("expired"))
            .unwrap();
        failed(reload().await, ": expired");
        // Another command has not failed, and is not run to find out.
        f.connections
            .store()
            .update(&id, &command("other"))
            .unwrap();
        assert_eq!(reload().await, ConnectionStatus::Disconnected);
        assert_eq!(runs(), 1);
        f.connections.children(&conn("pg")).await.unwrap();
        failed(reload().await, ": other");
        assert_eq!(runs(), 2);

        // A file that cannot be read replaces the failure until it is fixed.
        let config = dir.join("connection.toml");
        std::fs::write(&config, "engine = [").unwrap();
        failed(reload().await, "connection.toml");
        f.connections
            .store()
            .update(&id, &command("fixed"))
            .unwrap();
        assert_eq!(reload().await, ConnectionStatus::Disconnected);
        assert_eq!(runs(), 2);
    }

    #[tokio::test]
    async fn undoing_a_change_does_not_bring_the_failure_back() {
        let f = fixture();
        let old = postgres(PasswordSource::None);
        let mut new = old.clone();
        set_user(&mut new, "somebody_else");
        let id = create(&f, "pg", &old);
        let status = async || f.connections.list().await.unwrap()[0].status.clone();
        let save = |config| f.connections.store().update(&id, config).unwrap();

        // Seen only by the watcher (a collapsed connection), or only by a reader.
        for watched in [true, false] {
            assert!(f.connections.session("pg").await.is_err());
            assert!(matches!(status().await, ConnectionStatus::Failed(_)));
            save(&new);
            if watched {
                f.connections.reconcile().await;
            } else {
                assert_eq!(status().await, ConnectionStatus::Disconnected);
            }
            save(&old);
            assert_eq!(status().await, ConnectionStatus::Disconnected, "{watched}");
        }
    }

    #[tokio::test]
    async fn a_failure_recorded_after_the_file_changed_is_not_shown() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = postgres(PasswordSource::None);
        if let Engine::Postgres(pg) = &mut config.engine {
            pg.port = listener.local_addr().unwrap().port();
        }
        let f = fixture();
        let id = create(&f, "pg", &config);
        let old = config.clone();
        let connections = Arc::clone(&f.connections);
        let task = tokio::spawn(async move { connections.session("pg").await });
        let (stream, _) = listener.accept().await.unwrap();
        set_user(&mut config, "somebody_else");
        f.connections.store().update(&id, &config).unwrap();
        f.connections.reconcile().await;
        drop(stream);
        assert!(task.await.unwrap().is_err());
        // Nor after undoing the change, although nobody asked in between.
        f.connections.store().update(&id, &old).unwrap();
        assert_eq!(
            f.connections.list().await.unwrap()[0].status,
            ConnectionStatus::Disconnected
        );
    }

    #[tokio::test]
    async fn a_late_failure_keeps_the_one_of_the_new_configuration() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut old = postgres(PasswordSource::None);
        if let Engine::Postgres(pg) = &mut old.engine {
            pg.port = listener.local_addr().unwrap().port();
        }
        let f = fixture();
        approve_commands(&f.connections);
        let id = create(&f, "pg", &old);
        let connections = Arc::clone(&f.connections);
        let task = tokio::spawn(async move { connections.session("pg").await });
        let (stream, _) = listener.accept().await.unwrap();
        let command = ["sh", "-c", "echo expired >&2; exit 1"].map(str::to_owned);
        let new = postgres(PasswordSource::Command(command.to_vec()));
        f.connections.store().update(&id, &new).unwrap();
        f.connections.reconcile().await;
        f.connections.children(&conn("pg")).await.unwrap();
        let status = async || f.connections.list().await.unwrap()[0].status.clone();
        let failed = status().await;
        assert!(
            matches!(&failed, ConnectionStatus::Failed(message) if message.contains("expired")),
            "{failed:?}"
        );

        drop(stream);
        assert!(task.await.unwrap().is_err());
        assert_eq!(status().await, failed);
    }

    #[tokio::test]
    async fn a_failure_belongs_to_the_configuration_loaded_after_the_dialog() {
        let f = fixture();
        let old = postgres(PasswordSource::Prompt);
        let mut new = old.clone();
        set_user(&mut new, "somebody_else");
        let id = create(&f, "pg", &old);
        let status = async || f.connections.list().await.unwrap()[0].status.clone();
        let seen = holding(&f.connections);
        let (task, request) = connecting(&f, &seen, "pg").await;
        f.connections.store().update(&id, &new).unwrap();
        f.connections.reconcile().await;
        // Connects with the new configuration; nothing listens on port 1.
        answer(&f, &request, "typed").await;
        let message = task.await.unwrap().err().unwrap();
        assert_eq!(status().await, ConnectionStatus::Failed(message));
        f.connections.store().update(&id, &old).unwrap();
        assert_eq!(status().await, ConnectionStatus::Disconnected);

        // The same when the file cannot be loaded any more after the answer
        // (the connect only goes on once this test waits for it).
        let (task, request) = connecting(&f, &seen, "pg").await;
        answer(&f, &request, "typed").await;
        let file = f.connections.store().dir(&id).join("connection.toml");
        std::fs::write(file, "engine = [").unwrap();
        let message = task.await.unwrap().err().unwrap();
        assert!(message.contains("connection.toml"), "{message}");
        assert_eq!(status().await, ConnectionStatus::Failed(message));
        f.connections.store().update(&id, &old).unwrap();
        assert_eq!(status().await, ConnectionStatus::Disconnected);
    }

    #[tokio::test]
    async fn disk_deletion_revokes_disconnected_commands_but_keeps_drafts() {
        use querymoon_db::driver::TokenSource as _;
        let f = fixture();
        let connections = &f.connections;
        approve_commands(connections);
        let config = postgres(PasswordSource::Command(vec!["echo".into(), "test".into()]));
        let id = create(&f, "pg", &config);
        let source = connections.token_source(&id, &config).unwrap();
        assert!(connections.test("pg", &config, None).await.is_err());
        assert_eq!(source.known().as_deref(), Some("test"));
        connections.disconnect("pg").await.unwrap();
        connections.store().delete(&id).unwrap();
        connections.reconcile().await;
        assert_eq!(source.known(), None);
        connections.store().create(&id, &config).unwrap();
        let weak = Arc::downgrade(connections);
        connections.on_password_command(Arc::new(move |event| {
            if let crate::tokens::PasswordCommandEvent::Started(run) = event {
                assert!(run.needs_approval);
                weak.upgrade().unwrap().cancel_password_command(run.run_id);
            }
        }));
        assert_eq!(
            source.fetch(None).await,
            Err(crate::tokens::CANCELLED.into())
        );

        approve_commands(connections);
        assert!(connections.test("draft", &config, None).await.is_err());
        connections.reconcile().await;
        let draft = connections
            .token_source(&ConnectionId::new("draft").unwrap(), &config)
            .unwrap();
        assert_eq!(draft.known().as_deref(), Some("test"));
    }

    #[tokio::test]
    async fn saving_another_command_drops_the_token() {
        let f = fixture();
        approve_commands(&f.connections);
        let command = |token: &str| {
            let command = ["echo", token].map(str::to_owned).to_vec();
            postgres(PasswordSource::Command(command))
        };
        let (old, new) = (command("old"), command("new"));
        let known = |config| {
            use querymoon_db::driver::TokenSource as _;
            f.connections
                .token_source(&id_pg(), config)
                .unwrap()
                .known()
        };
        let save = |config: &ConnectionConfig, create| {
            let config = config.clone();
            let connections = Arc::clone(&f.connections);
            async move {
                connections
                    .save("pg", create, &config, PasswordChange::Keep)
                    .await
                    .unwrap();
            }
        };
        save(&old, true).await;
        // Nothing listens on port 1; the token is kept, it was not rejected.
        assert!(f.connections.session("pg").await.is_err());
        assert_eq!(known(&old).as_deref(), Some("old"));
        // A test before saving gives the token of the new command.
        assert!(f.connections.test("pg", &new, None).await.is_err());
        save(&new, false).await;
        assert_eq!(known(&old), None);
        assert_eq!(known(&new).as_deref(), Some("new"));
        save(&postgres(PasswordSource::None), false).await;
        assert_eq!(known(&new), None);
    }

    fn id_pg() -> ConnectionId {
        ConnectionId::new("pg").unwrap()
    }
}

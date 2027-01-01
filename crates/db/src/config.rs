//! The `connection.toml` schema: parsing, validation and writing.
//!
//! Parsing goes through a permissive serde layer ([`RawConfig`]) and is then
//! validated into [`ConnectionConfig`], so errors can be specific (e.g. a literal
//! password gets a hint instead of a generic type error). Writing updates an
//! existing document with `toml_edit`, keeping the user's comments.

use serde::{Deserialize, Serialize};
use std::fmt;
use toml_edit::{Array, DocumentMut, InlineTable, Item, value};

/// Default PostgreSQL port.
pub const DEFAULT_PORT: u16 = 5432;

/// Default MySQL / MariaDB port.
pub const DEFAULT_MYSQL_PORT: u16 = 3306;

/// A validated connection id: the connection's directory name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ConnectionId(String);

impl ConnectionId {
    /// Validates `raw`: letters, digits, `-`, `_`, `.`; not empty, not starting
    /// with `.`, at most 64 characters.
    ///
    /// # Errors
    ///
    /// Describes why `raw` is not a valid id.
    pub fn new(raw: &str) -> Result<Self, String> {
        if raw.is_empty() {
            return Err("the connection id must not be empty".into());
        }
        if raw.len() > 64 {
            return Err("the connection id must be at most 64 characters".into());
        }
        if raw.starts_with('.') {
            return Err("the connection id must not start with '.'".into());
        }
        if let Some(bad) = raw
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        {
            return Err(format!(
                "the connection id may only contain letters, digits, '-', '_' and '.', not {bad:?}"
            ));
        }
        Ok(Self(raw.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ConnectionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ConnectionId {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<ConnectionId> for String {
    fn from(id: ConnectionId) -> Self {
        id.0
    }
}

/// TLS usage for PostgreSQL and MySQL, with libpq's meaning (no certificate
/// verification).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum SslMode {
    Disable,
    #[default]
    Prefer,
    Require,
}

impl SslMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Disable => "disable",
            Self::Prefer => "prefer",
            Self::Require => "require",
        }
    }
}

/// Where a connection's password comes from. Never the TOML itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", tag = "kind", content = "var")]
pub enum PasswordSource {
    /// The OS keychain / secret service.
    #[default]
    Keyring,
    /// No password (e.g. trust or peer authentication).
    None,
    /// An environment variable of the app process.
    Env(String),
    /// Asked for in the app when needed and kept in memory until it quits.
    Prompt,
    /// The output of a command (program and arguments, run without a shell),
    /// kept in memory until the server rejects it.
    Command(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PostgresConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub ssl_mode: SslMode,
    pub password: PasswordSource,
    /// Schema searched first for unqualified names (`search_path`), set from the
    /// tree. Not managed by the connection dialog: saving the dialog keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_schema: Option<String>,
}

/// A MySQL or MariaDB server. Its databases are the schema level: one
/// connection sees every database the user may access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct MysqlConfig {
    pub host: String,
    pub port: u16,
    /// The default database (`USE`) for unqualified names; optional. Set in the
    /// connection dialog or from the tree ("Use as default database").
    pub database: Option<String>,
    pub user: String,
    pub ssl_mode: SslMode,
    pub password: PasswordSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct SqliteConfig {
    /// Database file: absolute, `~/…`, or relative to the connection directory.
    pub path: String,
}

/// Engine-specific settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", tag = "engine")]
pub enum Engine {
    Postgres(PostgresConfig),
    Mysql(MysqlConfig),
    Sqlite(SqliteConfig),
}

impl Engine {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Postgres(_) => "postgres",
            Self::Mysql(_) => "mysql",
            Self::Sqlite(_) => "sqlite",
        }
    }

    /// Where the password comes from; `None` for engines without one (SQLite).
    #[must_use]
    pub fn password(&self) -> Option<&PasswordSource> {
        match self {
            Self::Postgres(pg) => Some(&pg.password),
            Self::Mysql(my) => Some(&my.password),
            Self::Sqlite(_) => None,
        }
    }

    /// How the connection uses TLS; `None` for engines without a server (SQLite).
    #[must_use]
    pub fn ssl_mode(&self) -> Option<SslMode> {
        match self {
            Self::Postgres(pg) => Some(pg.ssl_mode),
            Self::Mysql(my) => Some(my.ssl_mode),
            Self::Sqlite(_) => None,
        }
    }

    /// Mutable [`password`](Self::password).
    pub fn password_mut(&mut self) -> Option<&mut PasswordSource> {
        match self {
            Self::Postgres(pg) => Some(&mut pg.password),
            Self::Mysql(my) => Some(&mut my.password),
            Self::Sqlite(_) => None,
        }
    }
}

/// What happens with an `UPDATE` or `DELETE` without `WHERE` (ADR 0056).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum UnfilteredWrites {
    /// Ask before running it.
    #[default]
    Ask,
    /// Run it like any other statement.
    Allow,
    /// Do not run it.
    Refuse,
}

impl UnfilteredWrites {
    /// The value in `connection.toml`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Allow => "allow",
            Self::Refuse => "refuse",
        }
    }
}

/// A validated `connection.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ConnectionConfig {
    /// Display name; the id is shown when absent.
    pub name: Option<String>,
    /// `UPDATE` and `DELETE` without `WHERE`.
    pub unfiltered_writes: UnfilteredWrites,
    pub engine: Engine,
}

#[derive(Deserialize)]
#[serde(
    untagged,
    deny_unknown_fields,
    expecting = "expected a password keyword or a table with exactly one key, `env` or `command`"
)]
enum RawPassword {
    Keyword(String),
    Env { env: String },
    Command { command: RawCommand },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawCommand {
    List(Vec<String>),
    Other(serde::de::IgnoredAny),
}

// One struct per engine, deserialized directly from the text (not through an
// internally tagged enum) so errors keep their position in the file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPostgres {
    #[allow(dead_code)] // Checked before; present so the key is allowed.
    engine: String,
    name: Option<String>,
    unfiltered_writes: Option<UnfilteredWrites>,
    host: Option<String>,
    port: Option<u16>,
    database: Option<String>,
    user: Option<String>,
    ssl_mode: Option<SslMode>,
    password: Option<RawPassword>,
    default_schema: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMysql {
    #[allow(dead_code)] // Checked before; present so the key is allowed.
    engine: String,
    name: Option<String>,
    unfiltered_writes: Option<UnfilteredWrites>,
    host: Option<String>,
    port: Option<u16>,
    database: Option<String>,
    user: Option<String>,
    ssl_mode: Option<SslMode>,
    password: Option<RawPassword>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSqlite {
    #[allow(dead_code)] // Checked before; present so the key is allowed.
    engine: String,
    name: Option<String>,
    unfiltered_writes: Option<UnfilteredWrites>,
    path: Option<String>,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn password(raw: Option<RawPassword>) -> Result<PasswordSource, String> {
    match raw {
        None => Ok(PasswordSource::Keyring),
        Some(RawPassword::Keyword(k)) if k == "keyring" => Ok(PasswordSource::Keyring),
        Some(RawPassword::Keyword(k)) if k == "none" => Ok(PasswordSource::None),
        Some(RawPassword::Keyword(k)) if k == "prompt" => Ok(PasswordSource::Prompt),
        Some(RawPassword::Keyword(_)) => Err(
            "`password` must be \"keyring\", \"prompt\", \"none\", { env = \"VAR\" } or \
             { command = [\"program\", \"argument\"] }; \
             passwords are never stored in connection.toml (use the keychain, an environment \
             variable, a command, or let the app ask)"
                .into(),
        ),
        Some(RawPassword::Env { env }) => non_empty(Some(env))
            .map(PasswordSource::Env)
            .ok_or_else(|| "`password = { env = ... }` needs a variable name".into()),
        Some(RawPassword::Command {
            command: RawCommand::List(command),
        }) if command.first().is_some_and(|p| !p.trim().is_empty()) => {
            Ok(PasswordSource::Command(command))
        }
        Some(RawPassword::Command { .. }) => Err(
            "`password = { command = ... }` needs a list of the program and its arguments, \
             e.g. [\"your-cli\", \"token\"] (it runs without a shell)"
                .into(),
        ),
    }
}

/// One-line description of a TOML error, with the line it refers to.
fn describe_toml_error(text: &str, err: &toml::de::Error) -> String {
    let message = err.message().trim();
    let Some(span) = err.span() else {
        return message.to_owned();
    };
    let start = span.start.min(text.len());
    let line_no = text[..start].matches('\n').count() + 1;
    let line = text.lines().nth(line_no - 1).unwrap_or_default().trim();
    if line.is_empty() {
        format!("line {line_no}: {message}")
    } else {
        format!("line {line_no} (`{line}`): {message}")
    }
}

/// Parses and validates `connection.toml` contents.
///
/// # Errors
///
/// A readable description of the first problem found.
pub fn parse(text: &str) -> Result<ConnectionConfig, String> {
    let table: toml::Table = toml::from_str(text).map_err(|e| describe_toml_error(text, &e))?;
    let engine = match table.get("engine") {
        None => return Err(format!("`engine` is required ({ENGINES})")),
        Some(toml::Value::String(engine)) => engine.as_str(),
        Some(_) => return Err(format!("`engine` must be a string ({ENGINES})")),
    };
    match engine {
        "postgres" => {
            let raw: RawPostgres =
                toml::from_str(text).map_err(|e| describe_toml_error(text, &e))?;
            let user = non_empty(raw.user).ok_or("`user` is required for postgres")?;
            Ok(ConnectionConfig {
                name: non_empty(raw.name),
                unfiltered_writes: raw.unfiltered_writes.unwrap_or_default(),
                engine: Engine::Postgres(PostgresConfig {
                    host: non_empty(raw.host).unwrap_or_else(|| "localhost".into()),
                    port: raw.port.unwrap_or(DEFAULT_PORT),
                    database: non_empty(raw.database).unwrap_or_else(|| user.clone()),
                    user,
                    ssl_mode: raw.ssl_mode.unwrap_or_default(),
                    password: password(raw.password)?,
                    default_schema: non_empty(raw.default_schema),
                }),
            })
        }
        "mysql" => {
            let raw: RawMysql = toml::from_str(text).map_err(|e| describe_toml_error(text, &e))?;
            Ok(ConnectionConfig {
                name: non_empty(raw.name),
                unfiltered_writes: raw.unfiltered_writes.unwrap_or_default(),
                engine: Engine::Mysql(MysqlConfig {
                    host: non_empty(raw.host).unwrap_or_else(|| "localhost".into()),
                    port: raw.port.unwrap_or(DEFAULT_MYSQL_PORT),
                    database: non_empty(raw.database),
                    user: non_empty(raw.user).ok_or("`user` is required for mysql")?,
                    ssl_mode: raw.ssl_mode.unwrap_or_default(),
                    password: password(raw.password)?,
                }),
            })
        }
        "sqlite" => {
            let raw: RawSqlite = toml::from_str(text).map_err(|e| describe_toml_error(text, &e))?;
            Ok(ConnectionConfig {
                name: non_empty(raw.name),
                unfiltered_writes: raw.unfiltered_writes.unwrap_or_default(),
                engine: Engine::Sqlite(SqliteConfig {
                    path: non_empty(raw.path).ok_or("`path` is required for sqlite")?,
                }),
            })
        }
        other => Err(format!("unknown engine {other:?}; supported are {ENGINES}")),
    }
}

/// The engines `engine` may name, for error messages.
const ENGINES: &str = "\"postgres\", \"mysql\" or \"sqlite\"";

const SERVER_KEYS: [&str; 7] = [
    "host",
    "port",
    "database",
    "user",
    "ssl_mode",
    "password",
    "default_schema",
];
const UNFILTERED_WRITES_KEY: &str = "unfiltered_writes";
const SQLITE_KEYS: [&str; 1] = ["path"];

fn password_item(source: &PasswordSource) -> Item {
    match source {
        PasswordSource::Keyring => value("keyring"),
        PasswordSource::None => value("none"),
        PasswordSource::Prompt => value("prompt"),
        PasswordSource::Env(var) => {
            let mut table = InlineTable::new();
            table.insert("env", var.as_str().into());
            value(table)
        }
        PasswordSource::Command(command) => {
            let mut table = InlineTable::new();
            let command: Array = command.iter().map(String::as_str).collect();
            table.insert("command", command.into());
            value(table)
        }
    }
}

/// Writes `config` into `doc`, keeping comments and unrelated formatting.
pub fn update_document(doc: &mut DocumentMut, config: &ConnectionConfig) {
    match &config.name {
        Some(name) => doc["name"] = value(name.as_str()),
        None => {
            doc.remove("name");
        }
    }
    doc["engine"] = value(config.engine.name());
    // The default is only written over another value.
    if config.unfiltered_writes != UnfilteredWrites::default()
        || doc.contains_key(UNFILTERED_WRITES_KEY)
    {
        doc[UNFILTERED_WRITES_KEY] = value(config.unfiltered_writes.as_str());
    }
    match &config.engine {
        Engine::Postgres(pg) => {
            for key in SQLITE_KEYS {
                doc.remove(key);
            }
            doc["host"] = value(pg.host.as_str());
            doc["port"] = value(i64::from(pg.port));
            doc["database"] = value(pg.database.as_str());
            doc["user"] = value(pg.user.as_str());
            doc["ssl_mode"] = value(pg.ssl_mode.as_str());
            doc["password"] = password_item(&pg.password);
        }
        Engine::Mysql(my) => {
            for key in SQLITE_KEYS.iter().chain(&["default_schema"]) {
                doc.remove(key);
            }
            doc["host"] = value(my.host.as_str());
            doc["port"] = value(i64::from(my.port));
            match &my.database {
                Some(database) => doc["database"] = value(database.as_str()),
                None => {
                    doc.remove("database");
                }
            }
            doc["user"] = value(my.user.as_str());
            doc["ssl_mode"] = value(my.ssl_mode.as_str());
            doc["password"] = password_item(&my.password);
        }
        Engine::Sqlite(sqlite) => {
            for key in SERVER_KEYS {
                doc.remove(key);
            }
            doc["path"] = value(sqlite.path.as_str());
        }
    }
}

/// Sets or removes the default schema in existing file contents, keeping
/// comments: `default_schema` for PostgreSQL, `database` (the default database)
/// for MySQL.
///
/// # Errors
///
/// `existing` is not valid TOML.
pub fn set_default_schema(existing: &str, schema: Option<&str>) -> Result<String, String> {
    let mut doc = existing.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    let key = if doc.get("engine").and_then(Item::as_str) == Some("mysql") {
        "database"
    } else {
        "default_schema"
    };
    match schema {
        Some(schema) => doc[key] = value(schema),
        None => {
            doc.remove(key);
        }
    }
    Ok(doc.to_string())
}

/// Serializes `config` into a new `connection.toml`.
#[must_use]
pub fn to_toml(config: &ConnectionConfig) -> String {
    let mut doc = DocumentMut::new();
    update_document(&mut doc, config);
    doc.to_string()
}

/// Applies `config` to existing file contents, keeping the user's comments. Falls
/// back to a fresh document if `existing` is not valid TOML.
#[must_use]
pub fn update_toml(existing: &str, config: &ConnectionConfig) -> String {
    let mut doc = existing
        .parse::<DocumentMut>()
        .unwrap_or_else(|_| DocumentMut::new());
    update_document(&mut doc, config);
    doc.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frontend types a connection's engine as the `engine` tag of
    /// [`Engine`] (`Engine["engine"]` in TypeScript); `name()` must be that tag.
    #[test]
    fn engine_name_is_the_serialized_tag() {
        for text in [
            "engine = \"postgres\"\nuser = \"me\"\n",
            "engine = \"mysql\"\nuser = \"me\"\n",
            "engine = \"sqlite\"\npath = \"db.sqlite\"\n",
        ] {
            let engine = parse(text).unwrap().engine;
            let json = serde_json::to_value(&engine).unwrap();
            assert_eq!(json["engine"], engine.name(), "{text}");
        }
    }

    #[test]
    fn unfiltered_writes_are_read_and_written_for_every_engine() {
        for text in [
            "engine = \"postgres\"\nuser = \"me\"\n",
            "engine = \"mysql\"\nuser = \"me\"\n",
            "engine = \"sqlite\"\npath = \"db.sqlite\"\n",
        ] {
            let mut config = parse(text).unwrap();
            assert_eq!(config.unfiltered_writes, UnfilteredWrites::Ask);
            assert!(!to_toml(&config).contains("unfiltered_writes"), "{text}");
            for setting in [UnfilteredWrites::Allow, UnfilteredWrites::Refuse] {
                config.unfiltered_writes = setting;
                let saved = update_toml(text, &config);
                assert_eq!(parse(&saved).unwrap(), config, "{saved}");
            }
            // Back to the default.
            let refuse = format!("{text}unfiltered_writes = \"refuse\"\n");
            config.unfiltered_writes = UnfilteredWrites::Ask;
            let saved = update_toml(&refuse, &config);
            assert!(saved.contains("unfiltered_writes = \"ask\""), "{saved}");

            let err = parse(&format!("{text}unfiltered_writes = \"never\"\n")).unwrap_err();
            assert!(err.contains("line 3"), "{err}");
            assert!(err.contains("`ask`, `allow`"), "{err}");
        }
    }

    #[test]
    fn default_schema_is_read_set_and_kept_by_dialog_saves() {
        let text = "# my db\nengine = \"postgres\"\nuser = \"me\"\ndefault_schema = \" shop \"\n";
        let Engine::Postgres(pg) = parse(text).unwrap().engine else {
            panic!("postgres expected");
        };
        assert_eq!(pg.default_schema.as_deref(), Some("shop"));
        // Saving from the dialog (which does not know the key) keeps it.
        let mut from_dialog = parse(text).unwrap();
        if let Engine::Postgres(pg) = &mut from_dialog.engine {
            pg.default_schema = None;
            pg.host = "db".into();
        }
        let saved = update_toml(text, &from_dialog);
        assert!(saved.contains("default_schema = \" shop \""), "{saved}");
        assert!(saved.contains("host = \"db\""), "{saved}");
        // Setting and clearing it keeps comments.
        let set = set_default_schema(text, Some("sales")).unwrap();
        assert!(set.starts_with("# my db\n"), "{set}");
        assert!(set.contains("default_schema = \"sales\""), "{set}");
        let cleared = set_default_schema(&set, None).unwrap();
        assert!(!cleared.contains("default_schema"), "{cleared}");
        assert!(set_default_schema("engine = [", Some("x")).is_err());
        // Empty means unset.
        let Engine::Postgres(pg) =
            parse("engine = \"postgres\"\nuser = \"me\"\ndefault_schema = \"\"")
                .unwrap()
                .engine
        else {
            panic!()
        };
        assert_eq!(pg.default_schema, None);
    }

    fn pg(text: &str) -> PostgresConfig {
        match parse(text).unwrap().engine {
            Engine::Postgres(pg) => pg,
            _ => panic!("expected postgres"),
        }
    }

    fn my(text: &str) -> MysqlConfig {
        match parse(text).unwrap().engine {
            Engine::Mysql(my) => my,
            _ => panic!("expected mysql"),
        }
    }

    #[test]
    fn mysql_with_defaults_and_all_fields() {
        assert_eq!(
            my("engine = \"mysql\"\nuser = \"me\""),
            MysqlConfig {
                host: "localhost".into(),
                port: DEFAULT_MYSQL_PORT,
                database: None,
                user: "me".into(),
                ssl_mode: SslMode::Prefer,
                password: PasswordSource::Keyring,
            }
        );
        let full = my(
            "engine = \"mysql\"\nhost = \"db\"\nport = 3307\ndatabase = \"shop\"\n\
                       user = \"me\"\nssl_mode = \"require\"\npassword = \"prompt\"",
        );
        assert_eq!(full.database.as_deref(), Some("shop"));
        assert_eq!(full.port, 3307);
        assert_eq!(full.ssl_mode, SslMode::Require);
        assert_eq!(full.password, PasswordSource::Prompt);
        let err = parse("engine = \"mysql\"").unwrap_err();
        assert!(err.contains("`user` is required for mysql"), "{err}");
        let err = parse("engine = \"mysql\"\nuser = \"u\"\ndefault_schema = \"x\"").unwrap_err();
        assert!(err.contains("default_schema"), "{err}");
        // An empty database means none.
        let blank = my("engine = \"mysql\"\nuser = \"u\"\ndatabase = \" \"");
        assert_eq!(blank.database, None);
    }

    #[test]
    fn mysql_round_trips_and_its_default_is_the_database() {
        let text = "# shop\nengine = \"mysql\"\nuser = \"u\"\npassword = { env = \"P\" }\n";
        let config = parse(text).unwrap();
        assert_eq!(parse(&to_toml(&config)).unwrap(), config);
        let set = set_default_schema(text, Some("sales")).unwrap();
        assert!(set.starts_with("# shop\n"), "{set}");
        assert_eq!(my(&set).database.as_deref(), Some("sales"));
        assert!(!set.contains("default_schema"), "{set}");
        let cleared = set_default_schema(&set, None).unwrap();
        assert_eq!(my(&cleared).database, None);
        // The dialog removes a cleared database, and keys of other engines.
        let mut config = parse(&set).unwrap();
        if let Engine::Mysql(my) = &mut config.engine {
            my.database = None;
        }
        let saved = update_toml(
            "path = \"x\"\ndefault_schema = \"s\"\ndatabase = \"d\"\n",
            &config,
        );
        assert!(!saved.contains("database"), "{saved}");
        assert!(!saved.contains("path"), "{saved}");
        assert!(!saved.contains("default_schema"), "{saved}");
        assert_eq!(config.engine.name(), "mysql");
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["engine"]["engine"], "mysql");
        assert_eq!(json["engine"]["database"], serde_json::Value::Null);
    }

    #[test]
    fn password_sources_of_engines() {
        let mut config = parse("engine = \"mysql\"\nuser = \"u\"\npassword = \"none\"").unwrap();
        assert_eq!(config.engine.password(), Some(&PasswordSource::None));
        *config.engine.password_mut().unwrap() = PasswordSource::Prompt;
        assert_eq!(config.engine.password(), Some(&PasswordSource::Prompt));
        let mut pg = parse("engine = \"postgres\"\nuser = \"u\"").unwrap();
        assert_eq!(pg.engine.password(), Some(&PasswordSource::Keyring));
        assert!(pg.engine.password_mut().is_some());
        let mut lite = parse("engine = \"sqlite\"\npath = \"a\"").unwrap();
        assert_eq!(lite.engine.password(), None);
        assert!(lite.engine.password_mut().is_none());
    }

    #[test]
    fn ids_are_validated() {
        for ok in ["local", "prod-db", "a.b_c", "X1"] {
            assert_eq!(ConnectionId::new(ok).unwrap().as_str(), ok);
        }
        for (bad, why) in [
            ("", "empty"),
            (".hidden", "start"),
            ("a/b", "'/'"),
            ("a b", "' '"),
            ("ü", "'ü'"),
        ] {
            let err = ConnectionId::new(bad).unwrap_err();
            assert!(err.contains(why), "{bad:?}: {err}");
        }
        assert!(
            ConnectionId::new(&"x".repeat(65))
                .unwrap_err()
                .contains("64")
        );
        assert_eq!(ConnectionId::new("db").unwrap().to_string(), "db");
    }

    #[test]
    fn postgres_with_all_fields() {
        let config = parse(
            r#"
            name = "Local"
            engine = "postgres"
            host = "db.example.com"
            port = 6543
            database = "app"
            user = "me"
            ssl_mode = "require"
            password = { env = "PGPASS" }
            "#,
        )
        .unwrap();
        assert_eq!(config.name.as_deref(), Some("Local"));
        assert_eq!(
            config.engine,
            Engine::Postgres(PostgresConfig {
                host: "db.example.com".into(),
                port: 6543,
                database: "app".into(),
                user: "me".into(),
                ssl_mode: SslMode::Require,
                password: PasswordSource::Env("PGPASS".into()),
                default_schema: None,
            })
        );
    }

    #[test]
    fn postgres_defaults() {
        let pg = pg("engine = \"postgres\"\nuser = \"me\"");
        assert_eq!(pg.host, "localhost");
        assert_eq!(pg.port, DEFAULT_PORT);
        assert_eq!(pg.database, "me");
        assert_eq!(pg.ssl_mode, SslMode::Prefer);
        assert_eq!(pg.password, PasswordSource::Keyring);
    }

    #[test]
    fn password_sources() {
        let with = |p: &str| {
            pg(&format!(
                "engine = \"postgres\"\nuser = \"u\"\npassword = {p}"
            ))
        };
        assert_eq!(with("\"keyring\"").password, PasswordSource::Keyring);
        assert_eq!(with("\"none\"").password, PasswordSource::None);
        assert_eq!(with("\"prompt\"").password, PasswordSource::Prompt);
        let literal = parse("engine = \"postgres\"\nuser = \"u\"\npassword = \"hunter2\"");
        assert!(literal.unwrap_err().contains("never stored"));
        let empty_env = parse("engine = \"postgres\"\nuser = \"u\"\npassword = { env = \" \" }");
        assert!(empty_env.unwrap_err().contains("variable name"));
    }

    #[test]
    fn password_tables_accept_only_one_source_and_no_extra_keys() {
        for fields in [
            r#"command = ["cli"], args = ["token"]"#,
            r#"env = "VAR", command = ["cli"]"#,
            r#"env = "VAR", extra = true"#,
        ] {
            for engine in ["postgres", "mysql"] {
                let text = format!(
                    r#"engine = "{engine}"
user = "u"
password = {{ {fields} }}"#
                );
                let error = parse(&text).unwrap_err();
                assert!(error.contains("exactly one"), "{error}");
            }
        }
    }

    #[test]
    fn password_commands_are_lists() {
        let parse = |p: &str| {
            parse(&format!(
                "engine = \"mysql\"\nuser = \"u\"\npassword = {{ command = {p} }}"
            ))
        };
        let config = parse(r#"["your-cli", "a b", ""]"#).unwrap();
        let command = ["your-cli", "a b", ""].map(str::to_owned).to_vec();
        assert_eq!(
            config.engine.password(),
            Some(&PasswordSource::Command(command))
        );
        assert_eq!(super::parse(&to_toml(&config)).unwrap(), config);
        assert_eq!(
            serde_json::to_value(config.engine.password()).unwrap(),
            serde_json::json!({"kind": "command", "var": ["your-cli", "a b", ""]})
        );
        for wrong in [r#""your-cli token""#, "[]", r#"[" "]"#, "[1]"] {
            let err = parse(wrong).unwrap_err();
            assert!(err.contains("needs a list"), "{wrong}: {err}");
        }
    }

    #[test]
    fn sqlite() {
        let config = parse("engine = \"sqlite\"\npath = \"app.db\"").unwrap();
        assert_eq!(config.name, None);
        assert_eq!(
            config.engine,
            Engine::Sqlite(SqliteConfig {
                path: "app.db".into()
            })
        );
    }

    #[test]
    fn readable_errors() {
        let cases = [
            ("engine = \"postgres\"", "`user` is required"),
            ("engine = \"sqlite\"", "`path` is required"),
            ("engine = \"oracle\"", "unknown engine \"oracle\""),
            ("user = \"me\"", "`engine` is required"),
            ("engine = 1", "`engine` must be a string"),
            ("engine = \"sqlite\"\npath = \"a\"\nhots = \"x\"", "hots"),
            ("engine = \"postgres\"\nuser = \"u\"\nport = 99999", "port"),
            (
                "engine = \"postgres\"\nuser = \"u\"\nssl_mode = \"maybe\"",
                "maybe",
            ),
            ("engine = [", ""),
        ];
        for (text, expected) in cases {
            let err = parse(text).unwrap_err();
            assert!(err.contains(expected), "{text:?}: {err}");
        }
    }

    #[test]
    fn errors_point_at_the_line() {
        let err = parse("engine = \"postgres\"\nuser = \"u\"\nport = 99999").unwrap_err();
        assert!(err.starts_with("line 3 (`port = 99999`): "), "{err}");
    }

    #[test]
    fn round_trips_through_toml() {
        let configs = [
            parse("engine = \"postgres\"\nuser = \"u\"\npassword = { env = \"P\" }").unwrap(),
            parse("name = \"N\"\nengine = \"postgres\"\nuser = \"u\"\npassword = \"none\"")
                .unwrap(),
            parse("engine = \"sqlite\"\npath = \"~/x.db\"").unwrap(),
            parse("engine = \"postgres\"\nuser = \"u\"\npassword = \"prompt\"").unwrap(),
        ];
        for config in configs {
            let text = to_toml(&config);
            assert_eq!(parse(&text).unwrap(), config, "{text}");
        }
    }

    #[test]
    fn update_keeps_comments_and_drops_other_engine_keys() {
        let existing =
            "# my prod database\nname = \"Old\" # trailing\nengine = \"sqlite\"\npath = \"a.db\"\n";
        let config = ConnectionConfig {
            name: Some("New".into()),
            unfiltered_writes: UnfilteredWrites::default(),
            engine: Engine::Postgres(PostgresConfig {
                host: "h".into(),
                port: 5432,
                database: "d".into(),
                user: "u".into(),
                ssl_mode: SslMode::Disable,
                password: PasswordSource::Keyring,
                default_schema: None,
            }),
        };
        let updated = update_toml(existing, &config);
        assert!(updated.contains("# my prod database"), "{updated}");
        assert!(updated.contains("name = \"New\""), "{updated}");
        assert!(!updated.contains("path"), "{updated}");
        assert_eq!(parse(&updated).unwrap(), config);

        let unnamed = ConnectionConfig {
            name: None,
            ..config
        };
        let updated = update_toml(&updated, &unnamed);
        assert!(!updated.contains("name ="), "{updated}");
        // Invalid existing TOML is replaced.
        assert_eq!(
            parse(&update_toml("engine = [", &unnamed)).unwrap(),
            unnamed
        );
    }

    #[test]
    fn serializes_for_frontend() {
        let config =
            parse("engine = \"postgres\"\nuser = \"u\"\npassword = { env = \"P\" }").unwrap();
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["engine"]["engine"], "postgres");
        assert_eq!(json["engine"]["sslMode"], "prefer");
        assert_eq!(
            json["engine"]["password"],
            serde_json::json!({"kind": "env", "var": "P"})
        );
        let back: ConnectionConfig = serde_json::from_value(json).unwrap();
        assert_eq!(back, config);
        let id: ConnectionId = serde_json::from_str("\"abc\"").unwrap();
        assert_eq!(String::from(id), "abc");
        assert!(serde_json::from_str::<ConnectionId>("\"a/b\"").is_err());
    }
}

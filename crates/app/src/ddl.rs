//! The DDL of a tree object (decision record 0040): shown in Neovim, copied,
//! written to a new SQL file of its connection or appended to one. Appending
//! goes into the file's buffer when Neovim has it loaded, else into the file.

use crate::connections::Connections;
use crate::editor::Editor;
use querymoon_db::driver::{DdlObject, ddl_text};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The DDL of `object` on connection `id`, as statements. Read on a session
/// of its own: PostgreSQL's needs an empty `search_path`, which the shared
/// metadata session must keep.
///
/// # Errors
///
/// Invalid or unconnectable connection, or the object has no DDL.
pub async fn statements(
    connections: &Connections,
    id: &str,
    object: &DdlObject,
) -> Result<Vec<String>, String> {
    let id = querymoon_db::config::ConnectionId::new(id)?;
    let session = connections.connect_separate(&id).await?;
    let statements = session.ddl(object).await.map_err(|e| e.0);
    session.close().await;
    statements
}

/// The title of the window that shows the DDL.
#[must_use]
pub fn title(object: &DdlObject) -> String {
    match object {
        DdlObject::Routine {
            name, arguments, ..
        } => format!("DDL of {name}({arguments})"),
        _ => format!("DDL of {}", object.name()),
    }
}

/// What goes between a file's text and appended text: nothing after an empty
/// file, else enough newlines for one blank line.
fn separator(end: &[u8]) -> &'static str {
    match end {
        [] | [.., b'\n', b'\n'] => "",
        [.., b'\n'] => "\n",
        _ => "\n\n",
    }
}

/// Appends `text` to the file `path`, after a blank line.
///
/// # Errors
///
/// I/O errors.
pub fn append_to_file(path: &Path, text: &str) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .open(path)
        .map_err(error)?;
    let length = file.metadata().map_err(error)?.len();
    let mut end = Vec::with_capacity(2);
    file.seek(SeekFrom::Start(length.saturating_sub(2)))
        .map_err(error)?;
    file.read_to_end(&mut end).map_err(error)?;
    file.write_all(format!("{}{text}", separator(&end)).as_bytes())
        .map_err(error)
}

/// Writes the DDL to a new SQL file `name` of connection `id`; returns its path.
///
/// # Errors
///
/// Invalid or taken name, missing connection, I/O errors.
pub fn new_file(
    connections: &Connections,
    id: &str,
    name: &str,
    statements: &[String],
) -> Result<PathBuf, String> {
    let path = connections.new_sql_file(id, name)?;
    if let Err(err) = std::fs::write(&path, ddl_text(statements)) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("{}: {err}", path.display()));
    }
    Ok(path)
}

/// Appends the DDL to the SQL file `name` of connection `id`: to its buffer
/// when Neovim has it loaded (unsaved, one change to undo), else to the file.
/// Returns the file's path.
///
/// # Errors
///
/// Missing connection or file, the buffer cannot be changed, I/O errors.
pub async fn append(
    connections: &Connections,
    editor: &Editor,
    id: &str,
    name: &str,
    statements: &[String],
) -> Result<PathBuf, String> {
    let path = crate::sql_files::existing(&connections.sql_dir(id)?, name)?;
    if !editor.append_to_file(&path, statements).await? {
        append_to_file(&path, &ddl_text(statements))?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use querymoon_db::config::{ConnectionConfig, ConnectionId, Engine, SqliteConfig};
    use querymoon_db::driver::RoutineKind;
    use querymoon_db::secrets::MemorySecrets;
    use querymoon_db::store::Store;
    use std::sync::Arc;

    #[test]
    fn titles_name_the_object() {
        let relation = DdlObject::Relation {
            schema: "s".into(),
            name: "t".into(),
        };
        assert_eq!(title(&relation), "DDL of t");
        let routine = DdlObject::Routine {
            schema: "s".into(),
            name: "f".into(),
            routine_kind: RoutineKind::Function,
            arguments: "a integer".into(),
        };
        assert_eq!(title(&routine), "DDL of f(a integer)");
    }

    #[test]
    fn appended_text_follows_a_blank_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sql");
        for (before, after) in [
            ("", "x;\n"),
            ("a", "a\n\nx;\n"),
            ("a\n", "a\n\nx;\n"),
            ("a\n\n", "a\n\nx;\n"),
            ("\n", "\n\nx;\n"),
        ] {
            std::fs::write(&path, before).unwrap();
            append_to_file(&path, "x;\n").unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), after, "{before:?}");
        }
        assert!(append_to_file(&dir.path().join("missing.sql"), "x").is_err());
    }

    fn connections(home: &Path) -> Connections {
        let connections = Connections::new(
            Store::new(home),
            home.to_path_buf(),
            Arc::new(MemorySecrets::default()),
            Arc::new(|_| None),
        );
        let id = ConnectionId::new("local").unwrap();
        let config = ConnectionConfig {
            name: None,
            unfiltered_writes: querymoon_db::config::UnfilteredWrites::default(),
            engine: Engine::Sqlite(SqliteConfig {
                path: "db.sqlite".into(),
            }),
        };
        connections.store().create(&id, &config).unwrap();
        let db = connections.store().dir(&id).join("db.sqlite");
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute_batch("create table t (id integer primary key);")
            .unwrap();
        connections
    }

    #[tokio::test]
    async fn writes_new_files_and_appends_to_files() {
        let home = tempfile::tempdir().unwrap();
        let connections = connections(home.path());
        let object = DdlObject::Relation {
            schema: "main".into(),
            name: "t".into(),
        };
        let ddl = statements(&connections, "local", &object).await.unwrap();
        assert_eq!(ddl, ["CREATE TABLE t (id integer primary key);"]);
        let path = new_file(&connections, "local", "t", &ddl).unwrap();
        assert_eq!(path.file_name().unwrap(), "t.sql");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "CREATE TABLE t (id integer primary key);\n"
        );
        assert_eq!(
            new_file(&connections, "local", "t", &ddl).unwrap_err(),
            "t.sql already exists"
        );
        // Without a running editor, the file itself gets the DDL.
        let editor = Editor::default();
        let appended = append(&connections, &editor, "local", "t.sql", &ddl)
            .await
            .unwrap();
        assert_eq!(appended.file_name().unwrap(), "t.sql");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "CREATE TABLE t (id integer primary key);\n\n\
             CREATE TABLE t (id integer primary key);\n"
        );
        assert_eq!(
            append(&connections, &editor, "local", "other.sql", &ddl)
                .await
                .unwrap_err(),
            "other.sql does not exist"
        );
        let gone = DdlObject::Relation {
            schema: "main".into(),
            name: "gone".into(),
        };
        assert_eq!(
            statements(&connections, "local", &gone).await.unwrap_err(),
            "gone no longer exists (refresh the connection)"
        );
    }
}

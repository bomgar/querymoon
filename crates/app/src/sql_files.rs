//! Renaming, duplicating, deleting and pasting the SQL files of a connection
//! (in its `sql/` directory). Files are named by their file name; new names are
//! normalized like new files ([`crate::files::sql_file_name`]) and never
//! replace an existing file.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::Serialize;

/// Whether `name` is a SQL file name as the tree lists them
/// ([`querymoon_db::store::Store::sql_files`]): one path component, `.sql`,
/// not hidden. Looser than a new name (which is trimmed, without `\`), so
/// every listed file can be renamed or deleted.
fn listed_name(name: &str) -> bool {
    !name.starts_with('.')
        && Path::new(name).file_name() == Some(std::ffi::OsStr::new(name))
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sql"))
}

/// The path of an existing SQL file `name` in `dir`, with `dir` resolved
/// (symlinks, `..`), so it matches the names of buffers opened from the tree.
///
/// # Errors
///
/// `name` is not a SQL file name as listed in the tree, or there is no such file.
pub fn existing(dir: &Path, name: &str) -> Result<PathBuf, String> {
    if !listed_name(name) {
        return Err(format!("{name} is not a SQL file name"));
    }
    let missing = || format!("{name} does not exist");
    let dir = dir.canonicalize().map_err(|_| missing())?;
    let path = dir.join(name);
    // The entry itself: a symlink is renamed or deleted, not its target.
    match path.symlink_metadata() {
        Ok(meta) if !meta.is_dir() => Ok(path),
        Ok(_) => Err(format!("{name} is not a file")),
        Err(_) => Err(missing()),
    }
}

/// The path for a new name next to `from`, unless that name is taken by another
/// file. The same file under a name that differs only in case (a case-only
/// rename on a case-insensitive file system) is not "taken".
fn target(from: &Path, raw_name: &str) -> Result<PathBuf, String> {
    let name = crate::files::sql_file_name(raw_name)?;
    let to = from.with_file_name(&name);
    match to.symlink_metadata() {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(to),
        Err(err) => Err(format!("{}: {err}", to.display())),
        Ok(meta) => {
            let same_file = from
                .symlink_metadata()
                .is_ok_and(|m| (m.dev(), m.ino()) == (meta.dev(), meta.ino()));
            let other_case = to != from
                && from.file_name().map(|n| n.to_string_lossy().to_lowercase())
                    == Some(name.to_lowercase());
            if same_file && other_case {
                Ok(to)
            } else {
                Err(format!("{name} already exists"))
            }
        }
    }
}

/// Renames `name` in `dir` to `new_name` (normalized). Returns the old and the
/// new path, which are the same if the name did not change (nothing to do).
///
/// # Errors
///
/// Missing file, invalid or taken new name, or I/O errors.
pub fn rename(dir: &Path, name: &str, new_name: &str) -> Result<(PathBuf, PathBuf), String> {
    let from = existing(dir, name)?;
    if crate::files::sql_file_name(new_name)? == name {
        return Ok((from.clone(), from));
    }
    let to = target(&from, new_name)?;
    // Checked above; a file created in between would be replaced, as with `mv`.
    std::fs::rename(&from, &to).map_err(|e| format!("cannot rename {name}: {e}"))?;
    Ok((from, to))
}

/// Copies `name` in `dir` to a new file `new_name` (normalized) and returns its
/// path. Never replaces an existing file.
///
/// # Errors
///
/// Missing file, invalid or taken new name, or I/O errors.
pub fn duplicate(dir: &Path, name: &str, new_name: &str) -> Result<PathBuf, String> {
    let from = existing(dir, name)?;
    let to = target(&from, new_name)?;
    if to.symlink_metadata().is_ok() {
        // The same file under another spelling: a copy would be itself.
        return Err(format!(
            "{} already exists",
            to.file_name().unwrap_or_default().display()
        ));
    }
    copy_new(&from, &to, name)?;
    Ok(to)
}

/// Copies the contents of `from` into a new file `to` (never replaced); a failed
/// copy leaves no partial file. `name` names `from` in errors.
fn copy_new(from: &Path, to: &Path, name: &str) -> Result<(), String> {
    let mut source = std::fs::File::open(from).map_err(|e| format!("cannot read {name}: {e}"))?;
    let mut copy = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(|e| format!("{}: {e}", to.display()))?;
    if let Err(err) = std::io::copy(&mut source, &mut copy) {
        drop(copy);
        let _ = std::fs::remove_file(to);
        return Err(format!("cannot copy {name}: {err}"));
    }
    Ok(())
}

/// Deletes `name` in `dir` permanently and returns the path it had.
///
/// # Errors
///
/// Missing file or I/O errors.
pub fn delete(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let path = existing(dir, name)?;
    std::fs::remove_file(&path).map_err(|e| format!("cannot delete {name}: {e}"))?;
    Ok(path)
}

/// A file on the clipboard, to paste into a connection's `sql/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PasteFile {
    /// Its path, as on the clipboard.
    pub source: String,
    /// The name it keeps in the target (normalized).
    pub name: String,
    /// Cut in the tree: pasting moves it.
    pub cut: bool,
    /// `name` is taken in the target: another name is needed.
    pub taken: bool,
    /// A free name in the target: `name`, or a `-copy` name when it is taken.
    pub suggestion: String,
}

/// What pasting the clipboard into a connection does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PastePlan {
    /// The SQL files to paste, in clipboard order.
    pub files: Vec<PasteFile>,
    /// The names of files on the clipboard that are not SQL files (not pasted).
    pub skipped: Vec<String>,
}

/// Whether `path` is a SQL file to paste: a file (or a link to one) named
/// `*.sql`, not hidden.
fn is_sql_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(listed_name)
        && path.metadata().is_ok_and(|m| m.is_file())
}

/// `path` with its directory resolved (symlinks, `..`) but not its last part,
/// which may be a symlink itself (as [`existing`] gives paths).
fn resolved(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => dir
            .canonicalize()
            .map_or_else(|_| path.to_owned(), |dir| dir.join(name)),
        _ => path.to_owned(),
    }
}

/// A name for a copy of `name` that is free in `dir` and not in `reserved`
/// (lower case: names given to other files of the same paste): `name` itself,
/// else `<stem>-copy.sql`, `<stem>-copy-2.sql`, … (like Duplicate's).
fn free_name(dir: &Path, name: &str, reserved: &HashSet<String>) -> String {
    let free = |candidate: &str| {
        !reserved.contains(&candidate.to_lowercase())
            && dir.join(candidate).symlink_metadata().is_err()
    };
    if free(name) {
        return name.to_owned();
    }
    let stem = Path::new(name)
        .file_stem()
        .map_or_else(|| name.to_owned(), |s| s.to_string_lossy().into_owned());
    let first = format!("{stem}-copy.sql");
    if free(&first) {
        return first;
    }
    let mut n = 2_u64;
    loop {
        let candidate = format!("{stem}-copy-{n}.sql");
        if free(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// What pasting `sources` (the clipboard's files) into `dir` does. `cut` is
/// the file cut in the tree, if any. A cut file already in `dir` stays where
/// it is (nothing to paste). A name taken by an earlier file of the same paste
/// counts as taken, and every taken file gets its own suggestion.
#[must_use]
pub fn paste_plan(sources: &[PathBuf], cut: Option<&Path>, dir: &Path) -> PastePlan {
    let cut = cut.map(resolved);
    let target = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
    let mut plan = PastePlan::default();
    let mut reserved = HashSet::new();
    for source in sources {
        let label = source.file_name().map_or_else(
            || source.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let name = match crate::files::sql_file_name(&label) {
            Ok(name) if is_sql_file(source) => name,
            _ => {
                plan.skipped.push(label);
                continue;
            }
        };
        let from = resolved(source);
        let is_cut = cut.as_deref() == Some(from.as_path());
        if is_cut && from.parent() == Some(target.as_path()) {
            continue;
        }
        let suggestion = free_name(&target, &name, &reserved);
        reserved.insert(suggestion.to_lowercase());
        plan.files.push(PasteFile {
            source: source.display().to_string(),
            taken: suggestion != name,
            name,
            cut: is_cut,
            suggestion,
        });
    }
    plan
}

/// Pastes the SQL file `source` into `dir` (created if missing) as `new_name`
/// (normalized): copied, or moved when `cut`. Returns the old and the new path
/// (the old one resolved like [`existing`]'s, to match its buffer). Never
/// replaces an existing file.
///
/// # Errors
///
/// `source` is not a SQL file, the name is invalid or taken, or I/O errors.
pub fn paste(
    source: &Path,
    dir: &Path,
    new_name: &str,
    cut: bool,
) -> Result<(PathBuf, PathBuf), String> {
    let label = source.file_name().map_or_else(
        || source.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    if !is_sql_file(source) {
        return Err(format!("{label} is not a SQL file"));
    }
    let name = crate::files::sql_file_name(new_name)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let dir = dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let from = resolved(source);
    let to = dir.join(&name);
    if !cut {
        if to.symlink_metadata().is_ok() {
            return Err(format!("{name} already exists"));
        }
        copy_new(&from, &to, &label)?;
        return Ok((from, to));
    }
    // A competing writer can take the name at any time after the paste plan.
    match renameat_with(CWD, &from, CWD, &to, RenameFlags::NOREPLACE).map_err(std::io::Error::from)
    {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            return Err(format!("{name} already exists"));
        }
        Err(err) if err.kind() == ErrorKind::CrossesDevices => {
            copy_new(&from, &to, &label)?;
            std::fs::remove_file(&from).map_err(|e| format!("cannot move {label}: {e}"))?;
        }
        Err(err) => return Err(format!("cannot move {label}: {err}")),
    }
    Ok((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sql_dir() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sql");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.sql"), "select 1;").unwrap();
        (tmp, dir)
    }

    #[test]
    fn existing_files_are_plain_sql_names_in_the_directory() {
        let (_tmp, dir) = sql_dir();
        let canonical = dir.canonicalize().unwrap();
        assert_eq!(existing(&dir, "a.sql").unwrap(), canonical.join("a.sql"));
        // Resolved like a canonical path, through `..` too.
        let roundabout = dir.join("../sql");
        assert_eq!(
            existing(&roundabout, "a.sql").unwrap(),
            canonical.join("a.sql")
        );
        for bad in ["a", "../a.sql", "x/a.sql", "a.sql/", ".a.sql", ".sql", ""] {
            assert!(
                existing(&dir, bad).unwrap_err().contains("not a SQL file"),
                "{bad}"
            );
        }
        assert!(
            existing(&dir, "b.sql")
                .unwrap_err()
                .contains("does not exist")
        );
        assert!(
            existing(&dir.join("missing"), "a.sql")
                .unwrap_err()
                .contains("does not exist")
        );
        std::fs::create_dir(dir.join("d.sql")).unwrap();
        assert!(existing(&dir, "d.sql").unwrap_err().contains("not a file"));
        // Listed names a new name could not have still work.
        for odd in [" a.sql", "a\\b.sql"] {
            std::fs::write(dir.join(odd), "").unwrap();
            assert_eq!(existing(&dir, odd).unwrap(), canonical.join(odd));
            let (_, to) = rename(&dir, odd, "plain").unwrap();
            delete(&dir, "plain.sql").unwrap();
            assert!(!to.exists());
        }
    }

    #[test]
    fn rename_normalizes_the_name_and_never_replaces_a_file() {
        let (_tmp, dir) = sql_dir();
        let (from, to) = rename(&dir, "a.sql", " report ").unwrap();
        assert_eq!(from, dir.canonicalize().unwrap().join("a.sql"));
        assert_eq!(to, dir.canonicalize().unwrap().join("report.sql"));
        assert!(!from.exists());
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "select 1;");

        std::fs::write(dir.join("other.sql"), "keep").unwrap();
        assert!(
            rename(&dir, "report.sql", "other")
                .unwrap_err()
                .contains("other.sql already exists")
        );
        // The same name: nothing to do (the dialog starts with it).
        for same in ["report.sql", " report "] {
            let (from, to) = rename(&dir, "report.sql", same).unwrap();
            assert_eq!(from, to);
            assert!(to.exists());
        }
        assert_eq!(
            std::fs::read_to_string(dir.join("other.sql")).unwrap(),
            "keep"
        );
        assert!(rename(&dir, "report.sql", "x/y").unwrap_err().contains('/'));
        assert!(
            rename(&dir, "gone.sql", "z")
                .unwrap_err()
                .contains("does not exist")
        );
    }

    #[test]
    fn the_same_file_in_other_case_is_not_taken() {
        let (_tmp, dir) = sql_dir();
        // On a case-sensitive file system (Linux), a hard link stands in for a
        // case-insensitive one's (macOS) other case.
        if !dir.join("A.sql").exists() {
            std::fs::hard_link(dir.join("a.sql"), dir.join("A.sql")).unwrap();
        }
        let (_, to) = rename(&dir, "a.sql", "A.sql").unwrap();
        assert!(to.ends_with("A.sql") && to.exists());
        // A copy onto itself is refused, also in other case.
        assert!(
            duplicate(&dir, "A.sql", "a")
                .unwrap_err()
                .contains("a.sql already exists")
        );
        // Another name for the same file is taken.
        std::fs::hard_link(dir.join("A.sql"), dir.join("b.sql")).unwrap();
        assert!(
            rename(&dir, "A.sql", "b")
                .unwrap_err()
                .contains("b.sql already exists")
        );
    }

    #[test]
    fn a_symlink_is_renamed_and_deleted_itself() {
        let (tmp, dir) = sql_dir();
        let outside = tmp.path().join("outside.sql");
        std::fs::write(&outside, "x").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link.sql")).unwrap();
        let (_, to) = rename(&dir, "link.sql", "moved").unwrap();
        assert!(to.symlink_metadata().unwrap().is_symlink());
        delete(&dir, "moved.sql").unwrap();
        assert!(to.symlink_metadata().is_err());
        assert!(outside.exists());
    }

    #[test]
    fn duplicate_copies_into_a_new_file() {
        let (_tmp, dir) = sql_dir();
        let copy = duplicate(&dir, "a.sql", "a-copy").unwrap();
        assert_eq!(copy, dir.canonicalize().unwrap().join("a-copy.sql"));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "select 1;");
        assert_eq!(
            std::fs::read_to_string(dir.join("a.sql")).unwrap(),
            "select 1;"
        );
        assert!(
            duplicate(&dir, "a.sql", "a-copy.sql")
                .unwrap_err()
                .contains("already exists")
        );
        assert!(
            duplicate(&dir, "a.sql", "a")
                .unwrap_err()
                .contains("already exists")
        );
        assert!(duplicate(&dir, "nope.sql", "b").is_err());
    }

    #[test]
    fn a_failed_copy_leaves_no_partial_file() {
        let (_tmp, dir) = sql_dir();
        // A directory named like a SQL file cannot be read as one.
        std::fs::create_dir(dir.join("d.sql")).unwrap();
        std::os::unix::fs::symlink(dir.join("d.sql"), dir.join("l.sql")).unwrap();
        assert!(
            duplicate(&dir, "l.sql", "copy")
                .unwrap_err()
                .contains("cannot copy")
        );
        assert!(!dir.join("copy.sql").exists());
    }

    /// A second connection's `sql/` (not created yet) next to [`sql_dir`]'s.
    fn other_dir(tmp: &tempfile::TempDir) -> PathBuf {
        tmp.path().join("other/sql")
    }

    #[test]
    fn free_names_add_copy_and_a_number() {
        let (_tmp, dir) = sql_dir();
        let none = HashSet::new();
        assert_eq!(free_name(&dir, "b.sql", &none), "b.sql");
        assert_eq!(free_name(&dir, "a.sql", &none), "a-copy.sql");
        std::fs::write(dir.join("a-copy.sql"), "").unwrap();
        std::fs::write(dir.join("a-copy-2.sql"), "").unwrap();
        assert_eq!(free_name(&dir, "a.sql", &none), "a-copy-3.sql");
        assert_eq!(free_name(&dir.join("missing"), "a.sql", &none), "a.sql");
        let reserved = HashSet::from(["b.sql".to_owned(), "a-copy-3.sql".to_owned()]);
        assert_eq!(free_name(&dir, "B.sql", &reserved), "B-copy.sql");
        assert_eq!(free_name(&dir, "a.sql", &reserved), "a-copy-4.sql");
    }

    #[test]
    fn the_plan_pastes_sql_files_and_skips_others() {
        let (tmp, dir) = sql_dir();
        let outside = tmp.path().join("q.SQL");
        std::fs::write(&outside, "x").unwrap();
        std::fs::write(tmp.path().join("notes.txt"), "").unwrap();
        std::fs::write(tmp.path().join(".hidden.sql"), "").unwrap();
        std::fs::create_dir(tmp.path().join("folder.sql")).unwrap();
        let sources = [
            dir.join("a.sql"),
            outside.clone(),
            tmp.path().join("notes.txt"),
            tmp.path().join(".hidden.sql"),
            tmp.path().join("folder.sql"),
            tmp.path().join("gone.sql"),
        ];
        let plan = paste_plan(&sources, None, &dir);
        assert_eq!(
            plan.skipped,
            ["notes.txt", ".hidden.sql", "folder.sql", "gone.sql"]
        );
        assert_eq!(
            plan.files,
            [
                PasteFile {
                    source: dir.join("a.sql").display().to_string(),
                    name: "a.sql".into(),
                    cut: false,
                    taken: true,
                    suggestion: "a-copy.sql".into(),
                },
                PasteFile {
                    source: outside.display().to_string(),
                    name: "q.SQL".into(),
                    cut: false,
                    taken: false,
                    suggestion: "q.SQL".into(),
                },
            ]
        );
        // Into a connection without `sql/` yet: nothing is taken.
        let plan = paste_plan(&sources[..1], None, &other_dir(&tmp));
        assert!(!plan.files[0].taken);
    }

    #[test]
    fn files_of_one_paste_do_not_get_the_same_name() {
        let (tmp, dir) = sql_dir();
        for sub in ["x", "y", "z"] {
            std::fs::create_dir(tmp.path().join(sub)).unwrap();
            std::fs::write(tmp.path().join(sub).join("q.sql"), sub).unwrap();
            std::fs::write(tmp.path().join(sub).join("a.sql"), sub).unwrap();
        }
        let sources: Vec<PathBuf> = ["x/q.sql", "y/q.sql", "x/a.sql", "y/a.sql"]
            .iter()
            .map(|p| tmp.path().join(p))
            .collect();
        let plan = paste_plan(&sources, None, &dir);
        let names: Vec<_> = plan
            .files
            .iter()
            .map(|f| (f.taken, f.suggestion.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                (false, "q.sql"),
                (true, "q-copy.sql"),
                (true, "a-copy.sql"),
                (true, "a-copy-2.sql"),
            ]
        );
    }

    #[test]
    fn a_cut_file_moves_and_stays_put_in_its_own_directory() {
        let (tmp, dir) = sql_dir();
        let a = dir.join("a.sql");
        // Named another way (`..`), it is still the cut file.
        let roundabout = dir.join("../sql/a.sql");
        let plan = paste_plan(
            std::slice::from_ref(&a),
            Some(&roundabout),
            &other_dir(&tmp),
        );
        assert!(plan.files[0].cut);
        assert_eq!(
            paste_plan(std::slice::from_ref(&a), Some(&a), &dir).files,
            []
        );
        let plan = paste_plan(std::slice::from_ref(&a), Some(&dir.join("b.sql")), &dir);
        assert!(!plan.files[0].cut);
    }

    #[test]
    fn paste_copies_into_another_connection() {
        let (tmp, dir) = sql_dir();
        let other = other_dir(&tmp);
        let (from, to) = paste(&dir.join("a.sql"), &other, " report ", false).unwrap();
        assert_eq!(from, dir.canonicalize().unwrap().join("a.sql"));
        assert_eq!(to, other.canonicalize().unwrap().join("report.sql"));
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "select 1;");
        assert!(from.exists());
        assert!(
            paste(&dir.join("a.sql"), &other, "report", false)
                .unwrap_err()
                .contains("report.sql already exists")
        );
        assert!(
            paste(&dir.join("a.sql"), &other, "", false)
                .unwrap_err()
                .contains("empty")
        );
        std::fs::write(tmp.path().join("n.txt"), "").unwrap();
        assert!(
            paste(&tmp.path().join("n.txt"), &other, "n", false)
                .unwrap_err()
                .contains("n.txt is not a SQL file")
        );
        // A directory that cannot be created.
        assert!(paste(&dir.join("a.sql"), &dir.join("a.sql/x"), "b", false).is_err());
    }

    #[test]
    fn cut_never_replaces_a_file_created_after_planning() {
        let (tmp, dir) = sql_dir();
        let other = other_dir(&tmp);
        let source = dir.join("a.sql");
        let plan = paste_plan(std::slice::from_ref(&source), Some(&source), &other);
        assert!(!plan.files[0].taken);
        std::fs::create_dir_all(&other).unwrap();
        let dest = other.join("a.sql");
        std::fs::write(&dest, "other writer").unwrap();
        assert_eq!(
            paste(&source, &other, "a.sql", true).unwrap_err(),
            "a.sql already exists"
        );
        assert_eq!(std::fs::read_to_string(source).unwrap(), "select 1;");
        assert_eq!(std::fs::read_to_string(dest).unwrap(), "other writer");
    }

    #[test]
    fn paste_moves_a_cut_file() {
        let (tmp, dir) = sql_dir();
        let other = other_dir(&tmp);
        let (from, to) = paste(&dir.join("a.sql"), &other, "a.sql", true).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "select 1;");
        assert!(
            paste(&dir.join("a.sql"), &other, "b", true)
                .unwrap_err()
                .contains("not a SQL file")
        );
        // A file that cannot be moved: its directory is read-only.
        std::fs::write(dir.join("c.sql"), "").unwrap();
        let mut perms = std::fs::metadata(&dir).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o555);
        std::fs::set_permissions(&dir, perms.clone()).unwrap();
        let moved = paste(&dir.join("c.sql"), &other, "c", true);
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        std::fs::set_permissions(&dir, perms).unwrap();
        // Root may move it anyway.
        if let Err(err) = moved {
            assert!(err.contains("cannot move c.sql"), "{err}");
        }
    }

    #[test]
    fn delete_removes_the_file() {
        let (_tmp, dir) = sql_dir();
        let path = delete(&dir, "a.sql").unwrap();
        assert!(path.ends_with("a.sql"));
        assert!(!dir.join("a.sql").exists());
        assert!(
            delete(&dir, "a.sql")
                .unwrap_err()
                .contains("does not exist")
        );
    }
}

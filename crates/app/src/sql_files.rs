//! Renaming, duplicating and deleting the SQL files of a connection (in its
//! `sql/` directory). Files are named by their file name; new names are
//! normalized like new files ([`crate::files::sql_file_name`]) and never
//! replace an existing file.

use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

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
    let mut source = std::fs::File::open(&from).map_err(|e| format!("cannot read {name}: {e}"))?;
    let mut copy = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&to)
        .map_err(|e| format!("{}: {e}", to.display()))?;
    if let Err(err) = std::io::copy(&mut source, &mut copy) {
        drop(copy);
        let _ = std::fs::remove_file(&to);
        return Err(format!("cannot copy {name}: {err}"));
    }
    Ok(to)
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

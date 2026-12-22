//! The connection tree's expanded and selected nodes, remembered per working
//! directory in `<working-dir>/.querymoon/tree.json`. The folder ignores itself
//! for git (a `.gitignore` of `*`), so this app state stays out of version
//! control even though the working directory is under it.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

/// Keys of the tree nodes to restore (as the frontend names them).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct TreeState {
    #[serde(default)]
    pub expanded: Vec<String>,
    #[serde(default)]
    pub selected: Option<String>,
}

/// Reads and writes the tree state of one working directory.
pub struct TreeStateStore {
    dir: PathBuf,
}

const FILE: &str = "tree.json";

impl TreeStateStore {
    #[must_use]
    pub fn new(working_dir: &Path) -> Self {
        Self {
            dir: working_dir.join(".querymoon"),
        }
    }

    /// The remembered state; a missing or broken file means none.
    #[must_use]
    pub fn load(&self) -> TreeState {
        std::fs::read_to_string(self.dir.join(FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Remembers `state`, replacing what was remembered.
    ///
    /// # Errors
    ///
    /// The folder or file cannot be written.
    pub fn save(&self, state: &TreeState) -> Result<(), String> {
        let failed =
            |path: &Path, e: std::io::Error| format!("cannot write {}: {e}", path.display());
        std::fs::create_dir_all(&self.dir).map_err(|e| failed(&self.dir, e))?;
        let ignore = self.dir.join(".gitignore");
        if !ignore.exists() {
            std::fs::write(&ignore, "*\n").map_err(|e| failed(&ignore, e))?;
        }
        let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
        // Write then rename, so a crash never leaves a half-written file.
        let path = self.dir.join(FILE);
        let mut file = NamedTempFile::new_in(&self.dir).map_err(|e| failed(&path, e))?;
        file.write_all(text.as_bytes())
            .map_err(|e| failed(&path, e))?;
        file.persist(&path).map_err(|e| failed(&path, e.error))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> TreeState {
        TreeState {
            expanded: vec!["c:pg".into(), "c:pg/s:public".into()],
            selected: Some("c:pg/s:public".into()),
        }
    }

    #[test]
    fn nothing_remembered_until_saved_then_loaded_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = TreeStateStore::new(dir.path());
        assert_eq!(store.load(), TreeState::default());
        store.save(&state()).unwrap();
        assert_eq!(TreeStateStore::new(dir.path()).load(), state());
        let folder = dir.path().join(".querymoon");
        assert_eq!(
            std::fs::read_to_string(folder.join(".gitignore")).unwrap(),
            "*\n"
        );
        assert!(!folder.join("tree.json.partial").exists());
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(folder.join("tree.json")).unwrap())
                .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"expanded": ["c:pg", "c:pg/s:public"], "selected": "c:pg/s:public"})
        );
    }

    #[test]
    fn existing_files_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(".querymoon");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(".gitignore"), "tree.json\n").unwrap();
        let partial = folder.join("tree.json.partial");
        std::fs::write(&partial, "unrelated").unwrap();
        let store = TreeStateStore::new(dir.path());
        store.save(&state()).unwrap();
        assert_eq!(store.load(), state());
        assert_eq!(std::fs::read_to_string(partial).unwrap(), "unrelated");
        assert_eq!(
            std::fs::read_to_string(folder.join(".gitignore")).unwrap(),
            "tree.json\n"
        );
    }

    #[test]
    fn broken_or_partial_files_mean_nothing_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(".querymoon");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("tree.json"), "{\"expanded\": 3}").unwrap();
        assert_eq!(TreeStateStore::new(dir.path()).load(), TreeState::default());
        std::fs::write(folder.join("tree.json"), "{\"selected\": \"c:x\"}").unwrap();
        assert_eq!(
            TreeStateStore::new(dir.path()).load(),
            TreeState {
                expanded: vec![],
                selected: Some("c:x".into())
            }
        );
    }

    #[test]
    fn write_errors_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the folder should go.
        std::fs::write(dir.path().join(".querymoon"), "").unwrap();
        let err = TreeStateStore::new(dir.path()).save(&state()).unwrap_err();
        assert!(err.contains("cannot write"), "{err}");
    }
}

//! Copy/export settings of the result panel: defaults from `config.toml`
//! `[results]`, overridden by the choices made in the toolbar, which are
//! remembered app-wide in `$XDG_STATE_HOME/querymoon/state.toml` (the app
//! never writes `config.toml`).

use querymoon_db::export::Format;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The effective settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ResultSettings {
    pub copy_format: Format,
    pub header: bool,
}

/// What the state file remembers (only what was changed).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Remembered {
    #[serde(skip_serializing_if = "Option::is_none")]
    copy_format: Option<Format>,
    #[serde(skip_serializing_if = "Option::is_none")]
    header: Option<bool>,
}

/// Settings with their state file.
pub struct ResultSettingsStore {
    path: PathBuf,
    defaults: ResultSettings,
    remembered: Mutex<Remembered>,
}

fn read(path: &Path) -> Remembered {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

impl ResultSettingsStore {
    /// Loads remembered choices from `path` (a missing or broken file means none).
    #[must_use]
    pub fn load(path: PathBuf, defaults: ResultSettings) -> Self {
        let remembered = read(&path);
        Self {
            path,
            defaults,
            remembered: Mutex::new(remembered),
        }
    }

    #[must_use]
    pub fn current(&self) -> ResultSettings {
        let remembered = self
            .remembered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ResultSettings {
            copy_format: remembered.copy_format.unwrap_or(self.defaults.copy_format),
            header: remembered.header.unwrap_or(self.defaults.header),
        }
    }

    /// Remembers new choices (fields left `None` stay as they are).
    ///
    /// # Errors
    ///
    /// The state file cannot be written.
    pub fn update(
        &self,
        copy_format: Option<Format>,
        header: Option<bool>,
    ) -> Result<ResultSettings, String> {
        let text = {
            let mut remembered = self
                .remembered
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if copy_format.is_some() {
                remembered.copy_format = copy_format;
            }
            if header.is_some() {
                remembered.header = header;
            }
            toml::to_string(&*remembered).map_err(|e| e.to_string())?
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        std::fs::write(&self.path, text)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))?;
        Ok(self.current())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULTS: ResultSettings = ResultSettings {
        copy_format: Format::Tsv,
        header: true,
    };

    #[test]
    fn defaults_until_changed_then_remembered_across_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/state.toml");
        let store = ResultSettingsStore::load(path.clone(), DEFAULTS);
        assert_eq!(store.current(), DEFAULTS);
        let changed = store.update(Some(Format::Csv), None).unwrap();
        assert_eq!(
            changed,
            ResultSettings {
                copy_format: Format::Csv,
                header: true
            }
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "copy_format = \"csv\"\n"
        );
        store.update(None, Some(false)).unwrap();
        let reloaded = ResultSettingsStore::load(path, DEFAULTS);
        assert_eq!(
            reloaded.current(),
            ResultSettings {
                copy_format: Format::Csv,
                header: false
            }
        );
    }

    #[test]
    fn broken_state_files_are_ignored_and_write_errors_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");
        std::fs::write(&path, "copy_format = 42").unwrap();
        let store = ResultSettingsStore::load(path, DEFAULTS);
        assert_eq!(store.current(), DEFAULTS);
        // A directory where the file should go: cannot write.
        let blocked = dir.path().join("blocked");
        std::fs::create_dir_all(blocked.join("state.toml")).unwrap();
        let store = ResultSettingsStore::load(blocked.join("state.toml"), DEFAULTS);
        assert!(
            store
                .update(Some(Format::Json), None)
                .unwrap_err()
                .contains("cannot write")
        );
        let json = serde_json::to_value(DEFAULTS).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"copyFormat": "tsv", "header": true})
        );
    }
}

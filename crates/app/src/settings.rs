//! The settings dialog's access to `config.toml` (decision record 0054): reads
//! the editable settings and writes changed ones, leaving the rest of the file
//! as the user wrote it. The running app keeps the config it was started with.

use crate::config::{self, AppConfig, CursorAnimation, FONT_SIZES};
use querymoon_db::driver::MAX_PAGE_SIZE;
use serde::{Deserialize, Serialize};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use toml_edit::{Document, DocumentMut, Item};

/// A setting that the dialog edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum SettingName {
    FontSize,
    CursorAnimation,
    BracketedPaste,
    PageSize,
    IdleCloseSecs,
    HistoryEnabled,
    HistoryMaxEntries,
}

/// A setting's value as the dialog shows and sends it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(untagged)]
pub enum SettingValue {
    Flag(bool),
    Number(f64),
    Choice(String),
}

/// A setting as found in the file.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct Setting {
    pub name: SettingName,
    /// The file's value, or the default.
    pub value: SettingValue,
    pub default: SettingValue,
    /// Whether the file sets it.
    pub configured: bool,
}

/// What the dialog shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum LoadedSettings {
    Ready {
        /// The config file for display.
        file: String,
        /// The file's text, `None` without a file. Saving expects it unchanged.
        text: Option<String>,
        settings: Vec<Setting>,
    },
    /// The file cannot be read or is invalid, so it is not edited here.
    Invalid { file: String, problem: String },
}

/// A new value, or `None` to go back to the default.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SettingChange {
    pub name: SettingName,
    pub value: Option<SettingValue>,
}

/// Why a value is not accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SettingError {
    pub name: SettingName,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum SaveOutcome {
    Saved,
    /// The file is not the one that was loaded; nothing was written.
    FileChanged,
    /// Some values are not accepted; nothing was written.
    Rejected {
        errors: Vec<SettingError>,
    },
}

/// The file accepts more, but larger numbers have no use.
const MAX_NUMBER: u32 = u32::MAX;

impl SettingName {
    const ALL: [Self; 7] = [
        Self::FontSize,
        Self::CursorAnimation,
        Self::BracketedPaste,
        Self::PageSize,
        Self::IdleCloseSecs,
        Self::HistoryEnabled,
        Self::HistoryMaxEntries,
    ];

    /// Section and key in `config.toml`.
    fn path(self) -> (&'static str, &'static str) {
        match self {
            Self::FontSize => ("ui", "font_size"),
            Self::CursorAnimation => ("editor", "cursor_animation"),
            Self::BracketedPaste => ("editor", "bracketed_paste"),
            Self::PageSize => ("results", "page_size"),
            Self::IdleCloseSecs => ("results", "idle_close_secs"),
            Self::HistoryEnabled => ("history", "enabled"),
            Self::HistoryMaxEntries => ("history", "max_entries"),
        }
    }

    #[allow(clippy::cast_precision_loss)] // Exact up to 2^53, and only shown.
    fn value_in(self, config: &AppConfig) -> SettingValue {
        match self {
            Self::FontSize => SettingValue::Number(config.ui.font_size),
            Self::CursorAnimation => SettingValue::Choice(
                match config.editor.cursor_animation {
                    CursorAnimation::Smear => "smear",
                    CursorAnimation::None => "none",
                }
                .to_owned(),
            ),
            Self::BracketedPaste => SettingValue::Flag(config.editor.bracketed_paste),
            Self::PageSize => SettingValue::Number(config.results.page_size as f64),
            Self::IdleCloseSecs => SettingValue::Number(config.results.idle_close_secs as f64),
            Self::HistoryEnabled => SettingValue::Flag(config.history.enabled),
            Self::HistoryMaxEntries => {
                SettingValue::Number(f64::from(config.history.max_entries.get()))
            }
        }
    }

    /// The value for the file, or why it is not accepted.
    fn to_toml(self, value: &SettingValue) -> Result<toml_edit::Value, String> {
        let max_page = u32::try_from(MAX_PAGE_SIZE).unwrap_or(MAX_NUMBER);
        match (self, value) {
            (Self::FontSize, SettingValue::Number(size)) if FONT_SIZES.contains(size) => {
                // Whole sizes without a fraction, as people write them.
                Ok(whole(*size, 0, MAX_NUMBER).map_or_else(|_| (*size).into(), Into::into))
            }
            (Self::FontSize, _) => Err(format!(
                "expected {} to {}",
                FONT_SIZES.start(),
                FONT_SIZES.end()
            )),
            (Self::PageSize, SettingValue::Number(n)) => whole(*n, 1, max_page).map(Into::into),
            (Self::IdleCloseSecs, SettingValue::Number(n)) => {
                whole(*n, 0, MAX_NUMBER).map(Into::into)
            }
            (Self::HistoryMaxEntries, SettingValue::Number(n)) => {
                whole(*n, 1, MAX_NUMBER).map(Into::into)
            }
            (Self::BracketedPaste | Self::HistoryEnabled, SettingValue::Flag(on)) => {
                Ok((*on).into())
            }
            (Self::CursorAnimation, SettingValue::Choice(choice))
                if ["smear", "none"].contains(&choice.as_str()) =>
            {
                Ok(choice.as_str().into())
            }
            _ => Err("unexpected value".to_owned()),
        }
    }
}

fn whole(number: f64, min: u32, max: u32) -> Result<i64, String> {
    if number.fract() == 0.0 && (f64::from(min)..=f64::from(max)).contains(&number) {
        #[allow(clippy::cast_possible_truncation)] // In range, and whole.
        return Ok(number as i64);
    }
    Err(format!("expected a whole number from {min} to {max}"))
}

/// `config.toml` as a file to edit.
pub struct SettingsFile {
    path: PathBuf,
    /// The path for display.
    display: String,
}

impl SettingsFile {
    #[must_use]
    pub fn new(path: PathBuf, display: String) -> Self {
        Self { path, display }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn display(&self) -> &str {
        &self.display
    }

    fn read(&self) -> Result<Option<String>, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(text)),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("cannot read {}: {err}", self.display)),
        }
    }

    /// The settings as the file has them now.
    #[must_use]
    pub fn load(&self) -> LoadedSettings {
        let loaded = self.read().and_then(|text| {
            let settings = settings_in(text.as_deref().unwrap_or_default())?;
            Ok((text, settings))
        });
        let file = self.display.clone();
        match loaded {
            Ok((text, settings)) => LoadedSettings::Ready {
                file,
                text,
                settings,
            },
            Err(problem) => LoadedSettings::Invalid { file, problem },
        }
    }

    /// Writes `changes` to the file if it still has the `loaded` text.
    ///
    /// # Errors
    ///
    /// The file cannot be read or written.
    pub fn save(
        &self,
        loaded: Option<&str>,
        changes: &[SettingChange],
    ) -> Result<SaveOutcome, String> {
        let current = self.read()?;
        if current.as_deref() != loaded {
            return Ok(SaveOutcome::FileChanged);
        }
        let mut text = current.unwrap_or_default();
        let mut errors = Vec::new();
        for SettingChange { name, value } in changes {
            let (section, key) = name.path();
            match value.as_ref().map(|value| name.to_toml(value)).transpose() {
                Ok(Some(value)) => text = set(&text, section, key, value)?,
                Ok(None) => text = unset(&text, section, key)?,
                Err(message) => errors.push(SettingError {
                    name: *name,
                    message,
                }),
            }
        }
        if !errors.is_empty() {
            return Ok(SaveOutcome::Rejected { errors });
        }
        let text = with_style_of(loaded.unwrap_or_default(), &text);
        // Never leave a file behind that the next start would ignore.
        config::parse(&text)?;
        self.write(&text)
            .map_err(|err| format!("cannot write {}: {err}", self.display))?;
        Ok(SaveOutcome::Saved)
    }

    fn write(&self, text: &str) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let target = link_target(&self.path)?;
        // Renaming would replace a read-only file, so ask for write access first.
        let permissions = match std::fs::OpenOptions::new().write(true).open(&target) {
            Ok(file) => Some(file.metadata()?.permissions()),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };
        let dir = target.parent().unwrap_or(Path::new("/"));
        let mut builder = tempfile::Builder::new();
        // The default is for private files. The umask applies to this one.
        let new_file = std::os::unix::fs::PermissionsExt::from_mode(0o666);
        let mut file = builder.permissions(new_file).tempfile_in(dir)?;
        if let Some(permissions) = permissions {
            file.as_file().set_permissions(permissions)?;
        }
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(&target).map_err(|err| err.error)?;
        Ok(())
    }
}

/// The file that `path` leads to, which need not exist: a rename onto a link
/// (e.g. into a dotfiles repository) would replace the link.
fn link_target(path: &Path) -> std::io::Result<PathBuf> {
    let mut target = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::read_link(&target) {
            Ok(link) => target = target.parent().unwrap_or(Path::new("/")).join(link),
            // Not a link, or nothing there yet.
            Err(err) if matches!(err.kind(), ErrorKind::InvalidInput | ErrorKind::NotFound) => {
                return Ok(target);
            }
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::other("too many symbolic links"))
}

fn settings_in(text: &str) -> Result<Vec<Setting>, String> {
    let config = config::parse(text)?;
    let doc = document(text)?;
    let defaults = AppConfig::default();
    Ok(SettingName::ALL
        .into_iter()
        .map(|name| {
            let (section, key) = name.path();
            Setting {
                name,
                value: name.value_in(&config),
                default: name.value_in(&defaults),
                configured: doc.get(section).and_then(|s| s.get(key)).is_some(),
            }
        })
        .collect())
}

fn document(text: &str) -> Result<Document<&str>, String> {
    Document::parse(text).map_err(|err| err.to_string())
}

/// `text` with `key` in `section` set to `value`.
fn set(text: &str, section: &str, key: &str, value: toml_edit::Value) -> Result<String, String> {
    let doc = document(text)?;
    let Some(table) = doc.get(section) else {
        // At the end, so comments keep their place.
        let gap = match text {
            "" => "",
            text if text.ends_with('\n') => "\n",
            _ => "\n\n",
        };
        return Ok(format!("{text}{gap}[{section}]\n{key} = {value}\n"));
    };
    if let Some(old) = table.get(key).and_then(Item::span) {
        return Ok(format!("{}{value}{}", &text[..old.start], &text[old.end..]));
    }
    edit_section(text, section, |table| {
        table.insert(key, value.into());
    })
}

/// `text` without `key` in `section`. In a `[section]` table, comments above it stay.
fn unset(text: &str, section: &str, key: &str) -> Result<String, String> {
    let doc = document(text)?;
    let Some(table) = doc.get(section) else {
        return Ok(text.to_owned());
    };
    // Not in an inline table, which may have more on the line.
    let found = table
        .as_table()
        .and_then(|table| table.get_key_value(key))
        .and_then(|(key, item)| Some((key.span()?.start, item.span()?.end)));
    if let Some((start, end)) = found {
        let line = text[..start].rfind('\n').map_or(0, |i| i + 1);
        let next = text[end..].find('\n').map_or(text.len(), |i| end + i + 1);
        return Ok(format!("{}{}", &text[..line], &text[next..]));
    }
    edit_section(text, section, |table| {
        table.remove(key);
    })
}

/// `text` with the byte order mark and line endings of `original`, which
/// `toml_edit` does not keep.
fn with_style_of(original: &str, text: &str) -> String {
    const BOM: char = '\u{feff}';
    let mut text = text.to_owned();
    if original.contains("\r\n") && !original.replace("\r\n", "").contains('\n') {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if original.starts_with(BOM) && !text.starts_with(BOM) {
        text.insert(0, BOM);
    }
    text
}

/// Edits through `toml_edit`, which keeps all values but may change the layout
/// of dotted keys and inline tables (decision record 0054).
fn edit_section(
    text: &str,
    section: &str,
    edit: impl FnOnce(&mut dyn toml_edit::TableLike),
) -> Result<String, String> {
    let mut doc = text.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    if let Some(table) = doc.get_mut(section).and_then(Item::as_table_like_mut) {
        edit(table);
    }
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn file(dir: &Path) -> SettingsFile {
        SettingsFile::new(dir.join("config.toml"), "~/config.toml".into())
    }

    fn number(name: SettingName, value: f64) -> SettingChange {
        SettingChange {
            name,
            value: Some(SettingValue::Number(value)),
        }
    }

    fn reset(name: SettingName) -> SettingChange {
        SettingChange { name, value: None }
    }

    /// Saves `changes` to a file with `text` and returns the new text.
    fn saved(text: &str, changes: &[SettingChange]) -> String {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        std::fs::write(file.path(), text).unwrap();
        assert_eq!(file.save(Some(text), changes), Ok(SaveOutcome::Saved));
        std::fs::read_to_string(file.path()).unwrap()
    }

    fn setting(loaded: &LoadedSettings, name: SettingName) -> Setting {
        let LoadedSettings::Ready { settings, .. } = loaded else {
            panic!("not ready: {loaded:?}");
        };
        settings.iter().find(|s| s.name == name).unwrap().clone()
    }

    #[test]
    fn loads_values_and_defaults_from_the_current_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        let missing = file.load();
        assert!(matches!(&missing, LoadedSettings::Ready { text: None, .. }));
        for name in SettingName::ALL {
            let setting = setting(&missing, name);
            assert!(!setting.configured);
            assert_eq!(setting.value, setting.default);
        }
        std::fs::write(
            file.path(),
            "[ui]\nfont_size = 13\n[editor]\ncursor_animation = \"none\"\n[history]\nenabled = true",
        )
        .unwrap();
        let loaded = file.load();
        assert_eq!(
            setting(&loaded, SettingName::FontSize),
            Setting {
                name: SettingName::FontSize,
                value: SettingValue::Number(13.0),
                default: SettingValue::Number(11.0),
                configured: true,
            }
        );
        assert_eq!(
            setting(&loaded, SettingName::CursorAnimation).value,
            SettingValue::Choice("none".into())
        );
        // Set to the default is still set.
        assert!(setting(&loaded, SettingName::HistoryEnabled).configured);
        assert!(!setting(&loaded, SettingName::HistoryMaxEntries).configured);
    }

    #[test]
    fn json_matches_what_the_frontend_exchanges() {
        let changes: Vec<SettingChange> = serde_json::from_str(
            r#"[{"name":"fontSize","value":12},{"name":"historyEnabled","value":false},
                {"name":"cursorAnimation","value":"none"},{"name":"pageSize","value":null}]"#,
        )
        .unwrap();
        assert_eq!(
            saved("", &changes),
            "[ui]\nfont_size = 12\n\n[history]\nenabled = false\n\n[editor]\ncursor_animation = \"none\"\n"
        );
        let rejected = SaveOutcome::Rejected {
            errors: vec![SettingError {
                name: SettingName::PageSize,
                message: "no".into(),
            }],
        };
        assert_eq!(
            serde_json::to_value(rejected).unwrap(),
            serde_json::json!({"outcome": "rejected", "errors": [{"name": "pageSize", "message": "no"}]})
        );
    }

    #[test]
    fn creates_a_missing_file_with_only_the_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(&dir.path().join("querymoon"));
        let changes = [number(SettingName::FontSize, 12.5)];
        assert_eq!(file.save(None, &changes), Ok(SaveOutcome::Saved));
        assert_eq!(
            std::fs::read_to_string(file.path()).unwrap(),
            "[ui]\nfont_size = 12.5\n"
        );
    }

    #[test]
    fn changes_only_the_value() {
        let text = "# mine\nworking_dir = '~/x'  # there\n\n[results]\n# rows\npage_size   =  1_00 # few\nheader=false\n# end\n";
        assert_eq!(
            saved(text, &[number(SettingName::PageSize, 200.0)]),
            text.replace("1_00", "200")
        );
    }

    #[test]
    fn adds_to_sections_in_any_notation() {
        let change = [number(SettingName::HistoryMaxEntries, 5.0)];
        for (text, expected) in [
            (
                "[history]\nenabled = true # yes\n\n# next\n[ui]\n",
                "[history]\nenabled = true # yes\nmax_entries = 5\n\n# next\n[ui]\n",
            ),
            (
                "history = { enabled = true }\n",
                "history = { enabled = true , max_entries = 5 }\n",
            ),
            (
                "history.enabled = true\n[ui]\n",
                "history.enabled = true\nhistory.max_entries = 5\n[ui]\n",
            ),
            (
                "# only a comment",
                "# only a comment\n\n[history]\nmax_entries = 5\n",
            ),
        ] {
            let result = saved(text, &change);
            let config = config::parse(&result).unwrap();
            assert_eq!(config.history.max_entries.get(), 5);
            assert_eq!(result.replace(' ', ""), expected.replace(' ', ""));
        }
    }

    #[test]
    fn reset_removes_the_key_and_keeps_comments() {
        let change = [reset(SettingName::FontSize)];
        for (text, expected) in [
            (
                "[ui]\n# text\nfont_size = 13 # big\n\n# next\n[editor]\n",
                "[ui]\n# text\n\n# next\n[editor]\n",
            ),
            ("[ui]\nfont_size = 13", "[ui]\n"),
            ("# a\nui.font_size = 13\n# b\n", "# a\n# b\n"),
            ("[editor]\n", "[editor]\n"),
            ("[ui]\n", "[ui]\n"),
        ] {
            assert_eq!(saved(text, &change), expected);
        }
        let inline = saved("ui = { font_size = 13 }\n", &change);
        assert_eq!(config::parse(&inline), Ok(AppConfig::default()));
    }

    #[test]
    fn other_values_survive_in_unusual_layouts() {
        let four = |text: &str| config::parse(text).unwrap().history.max_entries.get();
        for text in [
            "history = {\n  enabled = false\n  , max_entries = 4\n}\n",
            "history = {\n  # keep\n  enabled = false, max_entries = 4\n}\n",
            "history = {\n  max_entries = 4,\n  # off\n  enabled = false, # x\n}\n",
            "history = { max_entries = 4, enabled = false }\n",
        ] {
            let result = saved(text, &[reset(SettingName::HistoryEnabled)]);
            assert_eq!(four(&result), 4, "{result}");
            assert!(config::parse(&result).unwrap().history.enabled, "{result}");
        }
        // Dotted keys of different sections, mixed.
        let text = "history.enabled = false\nui.font_size = 12\nhistory.max_entries = 4\n[results]\nheader=false";
        let result = saved(text, &[number(SettingName::PageSize, 100.0)]);
        let mut expected = config::parse(text).unwrap();
        expected.results.page_size = 100;
        assert_eq!(config::parse(&result), Ok(expected), "{result}");
    }

    #[test]
    fn keeps_line_endings_and_byte_order_mark() {
        let text = "\u{feff}# mine\r\n[history]\r\nenabled = true\r\n";
        let changes = [
            number(SettingName::HistoryMaxEntries, 5.0),
            number(SettingName::FontSize, 12.0),
        ];
        assert_eq!(
            saved(text, &changes),
            format!("{text}max_entries = 5\r\n\r\n[ui]\r\nfont_size = 12\r\n")
        );
    }

    #[test]
    fn rejects_values_per_setting() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        for (name, bad, message) in [
            (SettingName::FontSize, 18.5, "expected 7.5 to 18"),
            (SettingName::PageSize, 0.0, "from 1 to 10000"),
            (SettingName::PageSize, 10_001.0, "from 1 to 10000"),
            (SettingName::PageSize, 1.5, "whole number"),
            (SettingName::IdleCloseSecs, -1.0, "from 0"),
            (SettingName::HistoryMaxEntries, 0.0, "from 1"),
            (SettingName::HistoryEnabled, 1.0, "unexpected"),
        ] {
            let changes = [number(name, bad), number(SettingName::FontSize, 12.0)];
            let Ok(SaveOutcome::Rejected { errors }) = file.save(None, &changes) else {
                panic!("accepted {name:?} = {bad}");
            };
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].name, name);
            assert!(errors[0].message.contains(message), "{errors:?}");
        }
        assert!(!file.path().exists());
    }

    #[test]
    fn a_clamped_page_size_does_not_block_other_changes() {
        assert_eq!(
            saved(
                "[results]\npage_size = 20000\n",
                &[number(SettingName::IdleCloseSecs, 0.0)]
            ),
            "[results]\npage_size = 20000\nidle_close_secs = 0\n"
        );
    }

    #[test]
    fn a_changed_file_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        let changes = [number(SettingName::FontSize, 12.0)];
        std::fs::write(file.path(), "# new\n").unwrap();
        for loaded in [None, Some("# old\n")] {
            assert_eq!(file.save(loaded, &changes), Ok(SaveOutcome::FileChanged));
        }
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), "# new\n");
        std::fs::remove_file(file.path()).unwrap();
        assert_eq!(
            file.save(Some("# new\n"), &changes),
            Ok(SaveOutcome::FileChanged)
        );
        assert!(!file.path().exists());
    }

    #[test]
    fn an_invalid_file_is_reported_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        let text = "[ui]\nfont_size = 99\n";
        std::fs::write(file.path(), text).unwrap();
        let LoadedSettings::Invalid { problem, .. } = file.load() else {
            panic!("loaded an invalid file");
        };
        assert!(problem.contains("font_size"), "{problem}");
        let change = [number(SettingName::PageSize, 5.0)];
        assert!(file.save(Some(text), &change).is_err());
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), text);

        std::fs::remove_file(file.path()).unwrap();
        std::fs::create_dir(file.path()).unwrap();
        assert!(
            matches!(file.load(), LoadedSettings::Invalid { problem, .. }
            if problem.contains("cannot read ~/config.toml"))
        );
    }

    #[test]
    fn writes_through_links_and_keeps_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        std::fs::create_dir(dir.path().join("dotfiles")).unwrap();
        let target = dir.path().join("dotfiles/qm.toml");
        std::os::unix::fs::symlink("dotfiles/link", file.path()).unwrap();
        std::os::unix::fs::symlink("qm.toml", dir.path().join("dotfiles/link")).unwrap();
        // The target may not exist yet.
        let size = |n| [number(SettingName::FontSize, n)];
        assert_eq!(file.save(None, &size(12.0)), Ok(SaveOutcome::Saved));
        let first = std::fs::read_to_string(&target).unwrap();
        std::fs::set_permissions(&target, PermissionsExt::from_mode(0o640)).unwrap();
        assert_eq!(file.save(Some(&first), &size(13.0)), Ok(SaveOutcome::Saved));
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "[ui]\nfont_size = 13\n"
        );
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        assert!(file.path().is_symlink());
        assert!(dir.path().join("dotfiles/link").is_symlink());
    }

    #[test]
    fn a_read_only_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path());
        std::fs::write(file.path(), "").unwrap();
        std::fs::set_permissions(file.path(), PermissionsExt::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new()
            .write(true)
            .open(file.path())
            .is_ok()
        {
            return; // Root may write anything.
        }
        let err = file
            .save(Some(""), &[number(SettingName::FontSize, 12.0)])
            .unwrap_err();
        assert!(err.contains("cannot write ~/config.toml"), "{err}");
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), "");
    }
}

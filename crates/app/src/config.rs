//! The app config file (`config.toml`), read once at startup.

use serde::Deserialize;
use std::io::ErrorKind;
use std::path::Path;

/// Contents of `config.toml`. Every field is optional; unknown keys are rejected so
/// typos are reported instead of silently ignored.
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    /// Where connections and SQL files live. Absolute or `~/...`.
    pub working_dir: Option<String>,
    /// Path to the `nvim` executable. Absolute or `~/...`; searched when unset.
    pub nvim: Option<String>,
    /// Keys for running SQL in SQL buffers (buffer-local, Neovim key notation).
    #[serde(default)]
    pub keymaps: Keymaps,
    #[serde(default)]
    pub panes: PaneShortcuts,
    #[serde(default)]
    pub history: HistoryConfig,
    /// How results are fetched.
    #[serde(default)]
    pub results: ResultsConfig,
    /// How the editor is drawn.
    #[serde(default)]
    pub editor: EditorConfig,
    /// Sizes of the app's own UI around the editor.
    #[serde(default)]
    pub ui: UiConfig,
    /// Theme token overrides, e.g. `accent = "#c4a7e7"` (see `theme::TOKENS`).
    #[serde(default)]
    pub theme: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryConfig {
    pub enabled: bool,
    pub max_entries: std::num::NonZeroU32,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entries: std::num::NonZeroU32::new(10_000).unwrap(),
        }
    }
}

/// Application shortcuts, independent of Neovim mappings.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PaneShortcuts {
    pub left: String,
    pub down: String,
    pub up: String,
    pub right: String,
    pub previous: String,
}

impl Default for PaneShortcuts {
    fn default() -> Self {
        Self::for_platform(cfg!(target_os = "macos"))
    }
}

impl PaneShortcuts {
    fn for_platform(mac: bool) -> Self {
        let prefix = if mac { "Ctrl+Cmd" } else { "Alt" };
        Self {
            left: format!("{prefix}+H"),
            down: format!("{prefix}+J"),
            up: format!("{prefix}+K"),
            right: format!("{prefix}+L"),
            previous: format!("{prefix}+P"),
        }
    }

    /// Applies the user's shortcuts to the platform defaults. A default whose
    /// keys the user gave to another action is disabled: defaults differ per
    /// platform, so a shared config cannot be expected to avoid all of them.
    fn resolve(overrides: PaneOverrides, mac: bool) -> Result<Self, String> {
        let mut shortcuts = Self::for_platform(mac);
        let mut used = std::collections::HashSet::new();
        let mut defaults = Vec::new();
        for (binding, custom) in [
            (&mut shortcuts.left, overrides.left),
            (&mut shortcuts.down, overrides.down),
            (&mut shortcuts.up, overrides.up),
            (&mut shortcuts.right, overrides.right),
            (&mut shortcuts.previous, overrides.previous),
        ] {
            let Some(custom) = custom else {
                defaults.push(binding);
                continue;
            };
            *binding = normalize_shortcut(&custom)?;
            if !binding.is_empty() && !used.insert(binding.clone()) {
                return Err(format!("duplicate [panes] shortcut {binding}"));
            }
        }
        for binding in defaults {
            if used.contains(binding) {
                binding.clear();
            }
        }
        Ok(shortcuts)
    }
}

/// `[panes]` as written by the user.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PaneOverrides {
    left: Option<String>,
    down: Option<String>,
    up: Option<String>,
    right: Option<String>,
    previous: Option<String>,
}

// By hand: ts-rs does not understand `#[serde(try_from)]`.
impl<'de> Deserialize<'de> for PaneShortcuts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let overrides = PaneOverrides::deserialize(deserializer)?;
        Self::resolve(overrides, cfg!(target_os = "macos")).map_err(serde::de::Error::custom)
    }
}

/// Brings a shortcut into the form the frontend compares with, e.g.
/// `Ctrl+Shift+B`. Empty (disabled) stays empty.
fn normalize_shortcut(binding: &str) -> Result<String, String> {
    if binding.is_empty() {
        return Ok(String::new());
    }
    let invalid = || {
        format!(
            "invalid [panes] shortcut {binding:?}, expected modifiers and a letter, e.g. Ctrl+Alt+J"
        )
    };
    let (mods, key) = binding.rsplit_once('+').ok_or_else(invalid)?;
    let mut parts: Vec<_> = mods.split('+').collect();
    let mut normalized = String::new();
    for name in ["Ctrl", "Alt", "Cmd", "Shift"] {
        if let Some(i) = parts.iter().position(|m| m.eq_ignore_ascii_case(name)) {
            parts.remove(i);
            normalized.push_str(name);
            normalized.push('+');
        }
    }
    if !parts.is_empty()
        || normalized == "Shift+"
        || key.len() != 1
        || !key.as_bytes()[0].is_ascii_alphabetic()
    {
        return Err(invalid());
    }
    normalized.push_str(&key.to_ascii_uppercase());
    Ok(normalized)
}

/// Keys of the querymoon plugin's mappings in SQL buffers. An empty string disables
/// a mapping.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Keymaps {
    /// Normal mode: run the statement under the cursor.
    pub run_statement: String,
    /// Visual mode: run the selection.
    pub run_selection: String,
    /// Normal mode: run the whole file.
    pub run_file: String,
    pub history: String,
    pub explain: String,
    pub explain_analyze: String,
    /// Normal mode: cancel the running query.
    pub cancel: String,
    /// Normal mode: commit the connection's transaction.
    pub commit: String,
    /// Normal mode: roll back the connection's transaction.
    pub rollback: String,
    /// Normal mode: switch auto-commit of the connection on or off.
    pub toggle_auto_commit: String,
    /// In the preview of edited result cells: apply the changes.
    pub apply_edits: String,
    /// In the preview of edited result cells: close it without applying
    /// (`<Esc>` always does).
    pub abort_edits: String,
}

impl Default for Keymaps {
    fn default() -> Self {
        Self {
            run_statement: "<C-CR>".into(),
            run_selection: "<C-CR>".into(),
            run_file: "<C-S-CR>".into(),
            history: String::new(),
            explain: "<C-F5>".into(),
            explain_analyze: "<C-S-F5>".into(),
            cancel: "<C-F2>".into(),
            commit: "<C-F3>".into(),
            rollback: "<C-F4>".into(),
            toggle_auto_commit: String::new(),
            apply_edits: "<CR>".into(),
            abort_edits: "q".into(),
        }
    }
}

impl Keymaps {
    /// The mappings as (plugin action, keys) pairs, disabled ones left out.
    #[must_use]
    pub fn enabled(&self) -> Vec<(String, String)> {
        [
            ("statement", &self.run_statement),
            ("selection", &self.run_selection),
            ("file", &self.run_file),
            ("history", &self.history),
            ("explain", &self.explain),
            ("explain_analyze", &self.explain_analyze),
            ("cancel", &self.cancel),
            ("commit", &self.commit),
            ("rollback", &self.rollback),
            ("auto_commit", &self.toggle_auto_commit),
            ("apply_edits", &self.apply_edits),
            ("abort_edits", &self.abort_edits),
        ]
        .into_iter()
        .filter(|(_, keys)| !keys.trim().is_empty())
        .map(|(action, keys)| (action.to_owned(), keys.trim().to_owned()))
        .collect()
    }
}

/// `[editor]` settings, sent to the frontend's editor.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields, rename_all(serialize = "camelCase"))]
#[cfg_attr(feature = "ts", ts(rename_all = "camelCase"))] // ts-rs ignores `rename_all(serialize)`.
pub struct EditorConfig {
    /// How the cursor moves between positions.
    pub cursor_animation: CursorAnimation,
    /// Paste like a terminal: Ctrl+Shift+V / Shift+Insert (Linux), Cmd+V (macOS)
    /// and middle click (Linux, primary selection) paste into Neovim instead of
    /// being sent as keys.
    pub bracketed_paste: bool,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            cursor_animation: CursorAnimation::default(),
            bracketed_paste: true,
        }
    }
}

/// `cursor_animation` in `[editor]`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum CursorAnimation {
    /// The cursor stretches along its path and settles (leading edge first).
    #[default]
    Smear,
    /// The cursor jumps.
    None,
}

/// `[ui]` settings, sent to the frontend.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields, rename_all(serialize = "camelCase"))]
#[cfg_attr(feature = "ts", ts(rename_all = "camelCase"))] // ts-rs ignores `rename_all(serialize)`.
pub struct UiConfig {
    /// Text size outside the editor in points like `guifont`, within [`FONT_SIZES`].
    /// Dialog titles, rows and controls scale with it.
    pub font_size: f64,
}

/// The accepted values of [`UiConfig::font_size`].
pub const FONT_SIZES: std::ops::RangeInclusive<f64> = 7.5..=18.0;

impl Default for UiConfig {
    fn default() -> Self {
        // As in ui/src/uiSizes.ts, which the UI shows until it has the settings.
        Self { font_size: 11.0 }
    }
}

impl UiConfig {
    fn validate(&self) -> Result<(), String> {
        if FONT_SIZES.contains(&self.font_size) {
            return Ok(());
        }
        Err(format!(
            "invalid [ui] font_size {}, expected {} to {}",
            self.font_size,
            FONT_SIZES.start(),
            FONT_SIZES.end()
        ))
    }
}

/// Default number of rows per page.
pub const DEFAULT_PAGE_SIZE: usize = 500;

/// `[results]` settings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResultsConfig {
    /// Rows fetched at once (first page and every further page), at most 10 000.
    pub page_size: usize,
    /// Seconds a result that was not read to the end stays open without
    /// scrolling; then it is closed (freeing database locks). 0 keeps it open.
    pub idle_close_secs: u64,
    /// Default format for copying rows/columns (until changed in the toolbar).
    pub copy_format: querymoon_db::export::Format,
    /// Default for writing a header row (column names) when copying/exporting.
    pub header: bool,
}

/// Default for [`ResultsConfig::idle_close_secs`].
pub const DEFAULT_IDLE_CLOSE_SECS: u64 = 60;

impl Default for ResultsConfig {
    fn default() -> Self {
        Self {
            page_size: DEFAULT_PAGE_SIZE,
            idle_close_secs: DEFAULT_IDLE_CLOSE_SECS,
            copy_format: querymoon_db::export::Format::Tsv,
            header: true,
        }
    }
}

impl ResultsConfig {
    /// The idle timeout, `None` when disabled.
    #[must_use]
    pub fn idle_timeout(&self) -> Option<std::time::Duration> {
        (self.idle_close_secs > 0).then(|| std::time::Duration::from_secs(self.idle_close_secs))
    }
}

/// Outcome of loading the config: the config to use, and a problem to report if the
/// file existed but could not be used (the defaults are used in that case).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LoadedConfig {
    pub config: AppConfig,
    pub problem: Option<String>,
}

/// Parses config file contents.
///
/// # Errors
///
/// Returns the parser's message if `text` is not a valid config.
pub fn parse(text: &str) -> Result<AppConfig, String> {
    let config: AppConfig =
        toml::from_str(text).map_err(|err| err.to_string().trim_end().to_owned())?;
    crate::theme::validate(&config.theme)?;
    config.ui.validate()?;
    Ok(config)
}

/// Loads the config from `path`. A missing file is not a problem; an unreadable or
/// invalid one yields the defaults plus a problem description.
#[must_use]
pub fn load(path: &Path) -> LoadedConfig {
    let fallback = |problem: String| LoadedConfig {
        config: AppConfig::default(),
        problem: Some(problem),
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match parse(&text) {
            Ok(config) => LoadedConfig {
                config,
                problem: None,
            },
            Err(err) => fallback(format!(
                "config file {} is invalid, using defaults: {err}",
                path.display()
            )),
        },
        Err(err) if err.kind() == ErrorKind::NotFound => LoadedConfig::default(),
        Err(err) => fallback(format!(
            "cannot read config file {}, using defaults: {err}",
            path.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_is_default() {
        assert_eq!(parse(""), Ok(AppConfig::default()));
    }

    #[test]
    fn parses_working_dir() {
        let config = parse("working_dir = \"~/dbs\"\n").unwrap();
        assert_eq!(config.working_dir.as_deref(), Some("~/dbs"));
    }

    #[test]
    fn parses_nvim_path() {
        let config = parse("nvim = \"/opt/nvim/bin/nvim\"").unwrap();
        assert_eq!(config.nvim.as_deref(), Some("/opt/nvim/bin/nvim"));
    }

    #[test]
    fn pane_shortcuts() {
        assert_eq!(super::PaneShortcuts::for_platform(true).left, "Ctrl+Cmd+H");
        assert_eq!(super::PaneShortcuts::for_platform(false).previous, "Alt+P");
        let config = parse(
            r#"[panes]
left = "shift+ctrl+b"
previous = ""
"#,
        )
        .unwrap();
        assert_eq!(config.panes.left, "Ctrl+Shift+B");
        assert_eq!(config.panes.down, super::PaneShortcuts::default().down);
        assert_eq!(config.panes.previous, "");
        for key in ["H", "Shift+H", "Alt+Alt+H", "Ctrl+", "Other+H", "Ctrl+ab"] {
            assert!(
                parse(&format!(
                    r#"[panes]
up = "{key}""#
                ))
                .is_err()
            );
        }
        assert!(
            parse(
                r#"[panes]
up = "Ctrl+B"
down = "ctrl+b""#
            )
            .unwrap_err()
            .contains("duplicate")
        );
    }

    #[test]
    fn custom_pane_shortcut_disables_a_colliding_default() {
        let resolve = |mac| {
            let overrides = PaneOverrides {
                previous: Some("alt+h".to_owned()),
                ..PaneOverrides::default()
            };
            PaneShortcuts::resolve(overrides, mac).unwrap()
        };
        let linux = resolve(false);
        assert_eq!(linux.previous, "Alt+H");
        assert_eq!(linux.left, "");
        assert_eq!(linux.down, "Alt+J");
        assert_eq!(resolve(true).left, "Ctrl+Cmd+H");
    }

    #[test]
    fn keymaps_and_results_have_defaults() {
        let config = parse("").unwrap();
        assert_eq!(config.keymaps, Keymaps::default());
        assert_eq!(config.results.page_size, DEFAULT_PAGE_SIZE);
        assert_eq!(
            config.keymaps.enabled(),
            [
                ("statement".to_owned(), "<C-CR>".to_owned()),
                ("selection".to_owned(), "<C-CR>".to_owned()),
                ("file".to_owned(), "<C-S-CR>".to_owned()),
                ("explain".to_owned(), "<C-F5>".to_owned()),
                ("explain_analyze".to_owned(), "<C-S-F5>".to_owned()),
                ("cancel".to_owned(), "<C-F2>".to_owned()),
                ("commit".to_owned(), "<C-F3>".to_owned()),
                ("rollback".to_owned(), "<C-F4>".to_owned()),
                ("apply_edits".to_owned(), "<CR>".to_owned()),
                ("abort_edits".to_owned(), "q".to_owned()),
            ]
        );
    }

    #[test]
    fn keymaps_can_be_changed_and_disabled() {
        let config = parse(
            "[keymaps]\nrun_statement = \"<leader>e\"\nrun_file = \"\"\n[results]\npage_size = 100\n",
        )
        .unwrap();
        assert_eq!(config.keymaps.run_statement, "<leader>e");
        assert_eq!(
            config.keymaps.cancel, "<C-F2>",
            "unset keys keep their default"
        );
        let enabled = config.keymaps.enabled();
        assert!(
            enabled.iter().all(|(action, _)| action != "file"),
            "{enabled:?}"
        );
        assert_eq!(config.results.page_size, 100);
        assert_eq!(
            config.results.idle_timeout(),
            Some(std::time::Duration::from_secs(DEFAULT_IDLE_CLOSE_SECS))
        );
        assert_eq!(
            config.results.copy_format,
            querymoon_db::export::Format::Tsv
        );
        assert!(config.results.header);
        let csv = parse("[results]\ncopy_format = \"csv\"\nheader = false").unwrap();
        assert_eq!(csv.results.copy_format, querymoon_db::export::Format::Csv);
        assert!(!csv.results.header);
        assert!(parse("[results]\ncopy_format = \"xml\"").is_err());
        let off = parse("[results]\nidle_close_secs = 0").unwrap();
        assert_eq!(off.results.idle_timeout(), None);
        assert!(parse("[keymaps]\nrun = \"x\"").unwrap_err().contains("run"));
        assert!(parse("[results]\npagesize = 1").is_err());
    }

    #[test]
    fn cursor_animation_defaults_to_smear() {
        assert_eq!(
            parse("").unwrap().editor.cursor_animation,
            CursorAnimation::Smear
        );
        let off = parse("[editor]\ncursor_animation = \"none\"").unwrap();
        assert_eq!(off.editor.cursor_animation, CursorAnimation::None);
        assert!(parse("[editor]\ncursor_animation = \"wobble\"").is_err());
        assert!(parse("[editor]\ncursor = \"smear\"").is_err());
        assert_eq!(
            serde_json::to_value(&off.editor).unwrap(),
            serde_json::json!({ "cursorAnimation": "none", "bracketedPaste": true })
        );
    }

    #[test]
    fn bracketed_paste_is_on_unless_turned_off() {
        assert!(parse("").unwrap().editor.bracketed_paste);
        assert!(
            parse("[editor]\ncursor_animation = \"none\"")
                .unwrap()
                .editor
                .bracketed_paste
        );
        let off = parse("[editor]\nbracketed_paste = false").unwrap();
        assert!(!off.editor.bracketed_paste);
        assert_eq!(
            serde_json::to_value(&off.editor).unwrap()["bracketedPaste"],
            serde_json::json!(false)
        );
        assert!(parse("[editor]\nbracketed_paste = \"yes\"").is_err());
    }

    #[test]
    fn ui_font_size_is_checked() {
        assert_eq!(parse("").unwrap().ui, UiConfig { font_size: 11.0 });
        assert_eq!(parse("[ui]").unwrap().ui, UiConfig { font_size: 11.0 });
        for (size, expected) in [("7.5", 7.5), ("13", 13.0), ("18", 18.0)] {
            let config = parse(&format!("[ui]\nfont_size = {size}")).unwrap();
            assert_eq!(
                config.ui,
                UiConfig {
                    font_size: expected
                }
            );
            assert_eq!(
                serde_json::to_value(&config.ui).unwrap(),
                serde_json::json!({ "fontSize": expected })
            );
        }
        for size in ["0", "7.4", "18.5", "-13", "nan", "inf"] {
            let err = parse(&format!("[ui]\nfont_size = {size}")).unwrap_err();
            assert!(err.contains("expected 7.5 to 18"), "{err}");
        }
        assert!(parse("[ui]\nfont_size = \"13\"").is_err());
        assert!(parse("[ui]\nfontsize = 13").is_err());
    }

    #[test]
    fn theme_overrides_are_parsed_and_checked() {
        let config = parse("[theme]\naccent = \"#c4a7e7\"\n").unwrap();
        assert_eq!(config.theme["accent"], "#c4a7e7");
        assert!(parse("").unwrap().theme.is_empty());
        assert!(
            parse("[theme]\naccnt = \"#fff\"")
                .unwrap_err()
                .contains("accnt")
        );
        assert!(
            parse("[theme]\nfg = \"blue\"")
                .unwrap_err()
                .contains("not a color")
        );
    }

    #[test]
    fn rejects_unknown_keys() {
        let err = parse("working_directory = \"/x\"").unwrap_err();
        assert!(err.contains("working_directory"), "{err}");
    }

    #[test]
    fn rejects_wrong_types() {
        assert!(parse("working_dir = 3").is_err());
    }

    #[test]
    fn missing_file_is_silent_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load(&dir.path().join("config.toml")),
            LoadedConfig::default()
        );
    }

    #[test]
    fn loads_valid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "working_dir = \"/srv/db\"").unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.config.working_dir.as_deref(), Some("/srv/db"));
        assert_eq!(loaded.problem, None);
    }

    #[test]
    fn invalid_file_falls_back_with_problem() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "working_dir = [").unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.config, AppConfig::default());
        let problem = loaded.problem.unwrap();
        assert!(problem.contains("invalid"), "{problem}");
        assert!(problem.contains("config.toml"), "{problem}");
    }

    #[test]
    fn unreadable_file_falls_back_with_problem() {
        // A directory where the file should be cannot be read as a file.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::create_dir(&path).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded.config, AppConfig::default());
        assert!(loaded.problem.unwrap().contains("cannot read"));
    }
}

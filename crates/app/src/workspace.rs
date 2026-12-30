//! Resolves the central working directory at startup.
//!
//! Persistent workspaces prefer `QUERYMOON_WORKING_DIR`, then the config, then
//! the data directory. Disposable runs require a fresh private workspace.

use crate::config::{self, AppConfig};
use crate::paths::{self, BaseDirs};
use crate::runtime_dir::RuntimeDir;
use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Environment variable that overrides the working directory for one run.
pub const WORKING_DIR_ENV: &str = "QUERYMOON_WORKING_DIR";

/// Where the working directory setting came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum WorkingDirSource {
    Default,
    Config,
    Env,
    Disposable,
}

/// The resolved workspace, as sent to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInfo {
    /// Working directory for display (`~` abbreviated).
    pub working_dir: String,
    /// Absolute working directory.
    pub working_dir_path: PathBuf,
    pub working_dir_source: WorkingDirSource,
    /// Config file location for display (`~` abbreviated), whether it exists or not.
    pub config_file: String,
    /// Human-readable problems found while resolving; empty when all is well.
    pub problems: Vec<String>,
    pub panes: config::PaneShortcuts,
    pub ui: config::UiConfig,
}

impl WorkspaceInfo {
    /// Window title showing the working directory.
    #[must_use]
    pub fn window_title(&self) -> String {
        format!("querymoon — {}", self.working_dir)
    }
}

/// Resolves the working directory from already-loaded inputs. Does not touch disk.
#[must_use]
pub fn resolve(
    dirs: &BaseDirs,
    config: &AppConfig,
    env_override: Option<OsString>,
    problems: &mut Vec<String>,
) -> (PathBuf, WorkingDirSource) {
    let candidates = [
        (
            env_override.and_then(|v| v.into_string().ok()),
            WorkingDirSource::Env,
            WORKING_DIR_ENV,
        ),
        (
            config.working_dir.clone(),
            WorkingDirSource::Config,
            "working_dir in config",
        ),
    ];
    for (raw, source, origin) in candidates {
        let Some(raw) = raw.filter(|r| !r.trim().is_empty()) else {
            continue;
        };
        let path = paths::expand_home(raw.trim(), &dirs.home);
        if path.is_absolute() {
            return (path, source);
        }
        problems.push(format!(
            "{origin} must be an absolute path or start with ~/, got {raw:?}; ignoring it"
        ));
    }
    (dirs.data.clone(), WorkingDirSource::Default)
}

/// Creates `dir` if needed; failures are recorded as a problem.
pub fn ensure_dir(dir: &Path, problems: &mut Vec<String>) {
    if let Err(err) = std::fs::create_dir_all(dir) {
        problems.push(format!(
            "cannot create working directory {}: {err}",
            dir.display()
        ));
    }
}

/// Everything resolved at startup.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub info: WorkspaceInfo,
    /// The config in effect (defaults if the file was missing or invalid).
    pub config: AppConfig,
    pub dirs: BaseDirs,
}

/// Full startup resolution: base dirs, config file, override, directory creation.
///
/// # Errors
///
/// Fails without a home directory or if a requested disposable workspace cannot be created.
pub fn load(
    var: impl Fn(&str) -> Option<OsString>,
    runtime: Option<&RuntimeDir>,
) -> Result<Loaded, String> {
    let mut dirs = BaseDirs::from_env(&var).map_err(|err| err.to_string())?;
    let config_file = dirs.config_file();
    let loaded = config::load(&config_file);
    let mut problems: Vec<String> = loaded.problem.into_iter().collect();
    let (working_dir, source) = match var("QUERYMOON_SECRETS").as_deref() {
        Some(value) if value == "memory" => {
            // Keychain accounts are paths. Editing persistent connections with a
            // different store could leave an old password attached to a new host.
            let root = runtime
                .ok_or("memory mode requires a private runtime directory")?
                .path();
            dirs.state = root.join("state");
            let dir = root.join("workspace");
            std::fs::create_dir(&dir)
                .map_err(|err| format!("cannot create disposable workspace: {err}"))?;
            (dir, WorkingDirSource::Disposable)
        }
        setting => {
            if setting.is_some_and(|value| !value.is_empty()) {
                problems.push(
                    "unknown QUERYMOON_SECRETS value (expected memory), using the keychain".into(),
                );
            }
            let resolved = resolve(&dirs, &loaded.config, var(WORKING_DIR_ENV), &mut problems);
            ensure_dir(&resolved.0, &mut problems);
            resolved
        }
    };
    let info = WorkspaceInfo {
        working_dir: paths::display_path(&working_dir, &dirs.home),
        working_dir_path: working_dir,
        working_dir_source: source,
        config_file: paths::display_path(&config_file, &dirs.home),
        problems,
        panes: loaded.config.panes.clone(),
        ui: loaded.config.ui.clone(),
    };
    Ok(Loaded {
        info,
        config: loaded.config,
        dirs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn dirs() -> BaseDirs {
        BaseDirs::from_env(|k| (k == "HOME").then(|| OsString::from("/home/u"))).unwrap()
    }

    fn config(working_dir: Option<&str>) -> AppConfig {
        AppConfig {
            working_dir: working_dir.map(str::to_owned),
            ..AppConfig::default()
        }
    }

    #[test]
    fn defaults_to_data_dir() {
        let mut problems = vec![];
        let (dir, source) = resolve(&dirs(), &config(None), None, &mut problems);
        assert_eq!(dir, PathBuf::from("/home/u/.local/share/querymoon"));
        assert_eq!(source, WorkingDirSource::Default);
        assert_eq!(problems, Vec::<String>::new());
    }

    #[test]
    fn config_value_with_tilde() {
        let mut problems = vec![];
        let (dir, source) = resolve(&dirs(), &config(Some(" ~/dbs ")), None, &mut problems);
        assert_eq!(dir, PathBuf::from("/home/u/dbs"));
        assert_eq!(source, WorkingDirSource::Config);
        assert_eq!(problems, Vec::<String>::new());
    }

    #[test]
    fn env_beats_config() {
        let mut problems = vec![];
        let (dir, source) = resolve(
            &dirs(),
            &config(Some("/from/config")),
            Some(OsString::from("/from/env")),
            &mut problems,
        );
        assert_eq!(dir, PathBuf::from("/from/env"));
        assert_eq!(source, WorkingDirSource::Env);
    }

    #[test]
    fn blank_values_are_skipped_silently() {
        let mut problems = vec![];
        let (_, source) = resolve(
            &dirs(),
            &config(Some("  ")),
            Some(OsString::new()),
            &mut problems,
        );
        assert_eq!(source, WorkingDirSource::Default);
        assert_eq!(problems, Vec::<String>::new());
    }

    #[test]
    fn relative_values_are_reported_and_skipped() {
        let mut problems = vec![];
        let (dir, source) = resolve(
            &dirs(),
            &config(Some("rel/config")),
            Some(OsString::from("rel/env")),
            &mut problems,
        );
        assert_eq!(source, WorkingDirSource::Default);
        assert_eq!(dir, dirs().data);
        assert_eq!(problems.len(), 2);
        assert!(problems[0].contains(WORKING_DIR_ENV));
        assert!(problems[1].contains("working_dir in config"));
    }

    #[test]
    fn window_title_shows_display_path() {
        let info = WorkspaceInfo {
            working_dir: "~/dbs".into(),
            working_dir_path: "/home/u/dbs".into(),
            working_dir_source: WorkingDirSource::Config,
            config_file: "~/.config/querymoon/config.toml".into(),
            panes: crate::config::PaneShortcuts::default(),
            ui: crate::config::UiConfig::default(),
            problems: vec![],
        };
        assert_eq!(info.window_title(), "querymoon — ~/dbs");
    }

    #[test]
    fn ensure_dir_reports_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        std::fs::write(&file, "").unwrap();
        let mut problems = vec![];
        ensure_dir(&file.join("sub"), &mut problems);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("cannot create working directory"));
    }

    fn env_in(home: &Path, extra: &[(&str, String)]) -> impl Fn(&str) -> Option<OsString> + use<> {
        let mut map: HashMap<String, OsString> = HashMap::new();
        map.insert("HOME".into(), home.as_os_str().to_owned());
        for (k, v) in extra {
            map.insert((*k).into(), v.into());
        }
        move |k| map.get(k).cloned()
    }

    #[test]
    fn load_without_config_creates_default_dir() {
        let home = tempfile::tempdir().unwrap();
        let info = load(env_in(home.path(), &[]), None).unwrap().info;
        assert_eq!(info.working_dir, "~/.local/share/querymoon");
        assert_eq!(info.working_dir_source, WorkingDirSource::Default);
        assert_eq!(info.config_file, "~/.config/querymoon/config.toml");
        assert_eq!(info.problems, Vec::<String>::new());
        assert!(info.working_dir_path.is_dir());
    }

    #[test]
    fn load_uses_config_file() {
        let home = tempfile::tempdir().unwrap();
        let cfg = home.path().join(".config/querymoon");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("config.toml"),
            "working_dir = \"~/work\"\nnvim = \"~/bin/nvim\"\n[ui]\nfont_size = 12.5",
        )
        .unwrap();
        let loaded = load(env_in(home.path(), &[]), None).unwrap();
        assert_eq!(loaded.config.nvim.as_deref(), Some("~/bin/nvim"));
        assert_eq!(loaded.dirs.home, home.path());
        let info = loaded.info;
        assert_eq!(info.ui, config::UiConfig { font_size: 12.5 });
        assert_eq!(info.working_dir, "~/work");
        assert_eq!(info.working_dir_source, WorkingDirSource::Config);
        assert!(home.path().join("work").is_dir());
    }

    #[test]
    fn load_with_broken_config_still_succeeds() {
        let home = tempfile::tempdir().unwrap();
        let cfg = home.path().join(".config/querymoon");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("config.toml"), "nonsense").unwrap();
        let info = load(env_in(home.path(), &[]), None).unwrap().info;
        assert_eq!(info.working_dir_source, WorkingDirSource::Default);
        assert_eq!(info.problems.len(), 1);
    }

    #[test]
    fn load_honours_env_override() {
        let home = tempfile::tempdir().unwrap();
        let target = home.path().join("demo");
        let info = load(
            env_in(
                home.path(),
                &[(WORKING_DIR_ENV, target.display().to_string())],
            ),
            None,
        )
        .unwrap()
        .info;
        assert_eq!(info.working_dir_source, WorkingDirSource::Env);
        assert_eq!(info.working_dir, "~/demo");
        assert!(target.is_dir());
    }

    #[test]
    fn memory_mode_never_uses_a_persistent_workspace() {
        let home = tempfile::tempdir().unwrap();
        let persistent = home.path().join("saved");
        let var = env_in(
            home.path(),
            &[
                ("QUERYMOON_SECRETS", "memory".into()),
                (WORKING_DIR_ENV, persistent.display().to_string()),
            ],
        );
        assert!(load(&var, None).is_err());
        let runtime = RuntimeDir::create_in(home.path()).unwrap();
        let loaded = load(&var, Some(&runtime)).unwrap();
        assert!(loaded.dirs.state.starts_with(runtime.path()));
        let log = crate::logging::AppLog::new(&loaded.dirs.state);
        let path = log.path().unwrap();
        assert!(path.exists());
        let info = loaded.info;
        assert_eq!(info.working_dir_source, WorkingDirSource::Disposable);
        assert!(info.working_dir_path.starts_with(runtime.path()));
        assert!(info.working_dir_path.is_dir());
        assert!(load(&var, Some(&runtime)).is_err());
        assert!(!persistent.exists());
        drop(runtime);
        assert!(!path.exists());
        assert!(!info.working_dir_path.exists());
    }

    #[test]
    fn unknown_secret_setting_warns_and_keeps_default_workspace() {
        let home = tempfile::tempdir().unwrap();
        let info = load(
            env_in(home.path(), &[("QUERYMOON_SECRETS", "Memory".into())]),
            None,
        )
        .unwrap()
        .info;
        assert_eq!(info.working_dir_source, WorkingDirSource::Default);
        assert!(info.problems[0].contains("QUERYMOON_SECRETS"));
    }

    #[test]
    fn load_without_home_fails() {
        assert_eq!(load(|_| None, None), Err(paths::NoHomeDir.to_string()));
    }

    #[test]
    fn serializes_camel_case_for_frontend() {
        let info = WorkspaceInfo {
            working_dir: "~/w".into(),
            working_dir_path: "/home/u/w".into(),
            working_dir_source: WorkingDirSource::Env,
            config_file: "~/c".into(),
            panes: crate::config::PaneShortcuts::default(),
            ui: crate::config::UiConfig::default(),
            problems: vec!["p".into()],
        };
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["workingDir"], "~/w");
        assert_eq!(json["workingDirPath"], "/home/u/w");
        assert_eq!(json["workingDirSource"], "env");
        assert_eq!(json["configFile"], "~/c");
        assert_eq!(json["ui"]["fontSize"], 9.75);
        assert_eq!(json["problems"][0], "p");
    }
}

//! Chooses where passwords are stored at startup.

use querymoon_db::secrets::{KeyringSecrets, MemorySecrets, SecretStore};
use std::ffi::{OsStr, OsString};
use std::sync::Arc;

/// Environment variable that keeps passwords out of the keychain for one run.
pub const SECRETS_ENV: &str = "QUERYMOON_SECRETS";

/// The store for this run: the platform keychain unless [`SECRETS_ENV`] says otherwise.
pub fn from_env(
    var: impl Fn(&str) -> Option<OsString>,
    problems: &mut Vec<String>,
) -> Arc<dyn SecretStore> {
    open(
        var(SECRETS_ENV).as_deref(),
        KeyringSecrets::platform,
        problems,
    )
}

/// The keychain opened by `keychain`, or in-memory secrets if `setting` (the value of
/// [`SECRETS_ENV`]) is `memory` or, with a visible problem, if it is unavailable.
fn open<S: SecretStore + 'static>(
    setting: Option<&OsStr>,
    keychain: impl FnOnce() -> Result<S, String>,
    problems: &mut Vec<String>,
) -> Arc<dyn SecretStore> {
    match setting {
        Some(value) if value == "memory" => return Arc::new(MemorySecrets::default()),
        Some(value) if !value.is_empty() => problems.push(format!(
            "{SECRETS_ENV}: unknown value \"{}\" (expected \"memory\"); using the keychain",
            value.display()
        )),
        _ => {}
    }
    match keychain() {
        Ok(store) => Arc::new(store),
        Err(err) => {
            problems.push(format!(
                "{err}; passwords are kept in memory only until the app closes"
            ));
            Arc::new(MemorySecrets::default())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keychain() -> Result<MemorySecrets, String> {
        let store = MemorySecrets::default();
        store.set("account", "from keychain")?;
        Ok(store)
    }

    #[test]
    fn memory_never_opens_the_keychain() {
        let mut problems = Vec::new();
        let store = open(
            Some(OsStr::new("memory")),
            || -> Result<MemorySecrets, String> { panic!("opened the keychain") },
            &mut problems,
        );
        store.set("account", "secret").unwrap();
        assert_eq!(store.get("account").unwrap().as_deref(), Some("secret"));
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn uses_the_keychain_by_default_and_reports_unknown_values() {
        for (setting, reported) in [(None, 0), (Some(""), 0), (Some("Memory"), 1)] {
            let mut problems = Vec::new();
            let store = open(setting.map(OsStr::new), keychain, &mut problems);
            assert_eq!(
                store.get("account").unwrap().as_deref(),
                Some("from keychain")
            );
            assert_eq!(problems.len(), reported, "{setting:?}: {problems:?}");
        }
    }

    #[test]
    fn falls_back_to_memory_without_a_keychain() {
        let mut problems = Vec::new();
        let store = open(
            None,
            || Err::<MemorySecrets, _>("no keychain".into()),
            &mut problems,
        );
        store.set("account", "secret").unwrap();
        assert_eq!(store.get("account").unwrap().as_deref(), Some("secret"));
        assert_eq!(
            problems,
            ["no keychain; passwords are kept in memory only until the app closes"]
        );
    }
}

//! Chooses where passwords are stored at startup.

use crate::workspace::{WorkingDirSource, WorkspaceInfo};
use querymoon_db::secrets::{KeyringSecrets, MemorySecrets, SecretStore};
use std::sync::Arc;

/// Only a disposable workspace may opt out of the platform keychain.
pub fn for_workspace(workspace: &mut WorkspaceInfo) -> Arc<dyn SecretStore> {
    open(
        workspace.working_dir_source,
        KeyringSecrets::platform,
        &mut workspace.problems,
    )
}

fn open<S: SecretStore + 'static>(
    source: WorkingDirSource,
    keychain: impl FnOnce() -> Result<S, String>,
    problems: &mut Vec<String>,
) -> Arc<dyn SecretStore> {
    if source == WorkingDirSource::Disposable {
        return Arc::new(MemorySecrets::default());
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
            WorkingDirSource::Disposable,
            || -> Result<MemorySecrets, String> { panic!("opened the keychain") },
            &mut problems,
        );
        store.set("account", "secret").unwrap();
        assert_eq!(store.get("account").unwrap().as_deref(), Some("secret"));
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn persistent_workspaces_use_the_keychain() {
        for source in [
            WorkingDirSource::Default,
            WorkingDirSource::Config,
            WorkingDirSource::Env,
        ] {
            let mut problems = Vec::new();
            let store = open(source, keychain, &mut problems);
            assert_eq!(
                store.get("account").unwrap().as_deref(),
                Some("from keychain")
            );
            assert!(problems.is_empty(), "{problems:?}");
        }
    }

    #[test]
    fn falls_back_to_memory_without_a_keychain() {
        let mut problems = Vec::new();
        let store = open(
            WorkingDirSource::Default,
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

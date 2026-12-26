//! Connection secrets: never in `connection.toml`, but in the OS keychain (or an
//! environment variable the user names).

use crate::config::PasswordSource;
use keyring_core::{CredentialStore, Error as KeyringError};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// Keychain service name for all entries of this app.
pub const SERVICE: &str = "querymoon";

/// Stores secrets by account. Implementations may block (call off the async
/// runtime).
pub trait SecretStore: Send + Sync {
    /// The secret, or `None` if there is none.
    ///
    /// # Errors
    ///
    /// The store could not be accessed.
    fn get(&self, account: &str) -> Result<Option<String>, String>;

    /// Stores or replaces a secret.
    ///
    /// # Errors
    ///
    /// The store could not be accessed.
    fn set(&self, account: &str, secret: &str) -> Result<(), String>;

    /// Removes a secret; removing a missing one is not an error.
    ///
    /// # Errors
    ///
    /// The store could not be accessed.
    fn delete(&self, account: &str) -> Result<(), String>;
}

/// The keychain account of a connection: its absolute directory.
#[must_use]
pub fn account_for(connection_dir: &Path) -> String {
    connection_dir.display().to_string()
}

/// In-memory secrets (tests, or when no keychain is available).
#[derive(Debug, Default)]
pub struct MemorySecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn get(&self, account: &str) -> Result<Option<String>, String> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(account)
            .cloned())
    }

    fn set(&self, account: &str, secret: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(account.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(account);
        Ok(())
    }
}

/// Secrets in a `keyring-core` credential store (the OS keychain in the app).
pub struct KeyringSecrets {
    store: Arc<CredentialStore>,
}

impl KeyringSecrets {
    /// Uses the given credential store.
    #[must_use]
    pub fn with_store(store: Arc<CredentialStore>) -> Self {
        Self { store }
    }

    /// Uses the platform keychain: macOS Keychain or the Secret Service on Linux.
    ///
    /// # Errors
    ///
    /// The platform store is not available (e.g. no Secret Service running).
    pub fn platform() -> Result<Self, String> {
        platform_store()
            .map(Self::with_store)
            .map_err(|e| format!("keychain unavailable: {e}"))
    }

    fn entry(&self, account: &str) -> Result<keyring_core::Entry, String> {
        self.store
            .build(SERVICE, account, None)
            .map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "macos")]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(apple_native_keyring_store::keychain::Store::new()?)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(zbus_secret_service_keyring_store::Store::new()?)
}

impl SecretStore for KeyringSecrets {
    fn get(&self, account: &str) -> Result<Option<String>, String> {
        match self.entry(account)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    fn set(&self, account: &str, secret: &str) -> Result<(), String> {
        self.entry(account)?
            .set_password(secret)
            .map_err(|e| e.to_string())
    }

    fn delete(&self, account: &str) -> Result<(), String> {
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

/// Resolves the password for a connection from its source. A
/// [`PasswordSource::Prompt`] or [`PasswordSource::Command`] password is not
/// stored anywhere: the app obtains it, so this resolves to `None`.
///
/// # Errors
///
/// The keychain could not be read, or the named environment variable is unset.
pub fn resolve_password(
    source: &PasswordSource,
    account: &str,
    secrets: &dyn SecretStore,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>, String> {
    match source {
        PasswordSource::None | PasswordSource::Prompt | PasswordSource::Command(_) => Ok(None),
        PasswordSource::Keyring => secrets
            .get(account)
            .map_err(|e| format!("cannot read the password from the keychain: {e}")),
        PasswordSource::Env(var) => env(var)
            .map(Some)
            .ok_or_else(|| format!("environment variable {var} (the password source) is not set")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exercise(store: &dyn SecretStore) {
        assert_eq!(store.get("acc"), Ok(None));
        store.set("acc", "s3cret").unwrap();
        assert_eq!(store.get("acc"), Ok(Some("s3cret".into())));
        store.set("acc", "new").unwrap();
        assert_eq!(store.get("acc"), Ok(Some("new".into())));
        store.delete("acc").unwrap();
        assert_eq!(store.get("acc"), Ok(None));
        store.delete("acc").unwrap();
    }

    #[test]
    fn memory_store_round_trip() {
        exercise(&MemorySecrets::default());
    }

    #[test]
    fn keyring_store_round_trip_with_mock_backend() {
        let store = keyring_core::mock::Store::new().unwrap();
        exercise(&KeyringSecrets::with_store(store));
    }

    #[test]
    fn accounts_are_connection_dirs() {
        assert_eq!(
            account_for(Path::new("/w/connections/a")),
            "/w/connections/a"
        );
    }

    #[test]
    fn resolves_each_password_source() {
        let secrets = MemorySecrets::default();
        secrets.set("acc", "from-keychain").unwrap();
        let env = |var: &str| (var == "PGPASS").then(|| "from-env".to_owned());
        assert_eq!(
            resolve_password(&PasswordSource::Keyring, "acc", &secrets, env),
            Ok(Some("from-keychain".into()))
        );
        assert_eq!(
            resolve_password(&PasswordSource::Keyring, "other", &secrets, env),
            Ok(None)
        );
        assert_eq!(
            resolve_password(&PasswordSource::None, "acc", &secrets, env),
            Ok(None)
        );
        assert_eq!(
            resolve_password(&PasswordSource::Prompt, "acc", &secrets, env),
            Ok(None)
        );
        assert_eq!(
            resolve_password(&PasswordSource::Env("PGPASS".into()), "acc", &secrets, env),
            Ok(Some("from-env".into()))
        );
        let err = resolve_password(&PasswordSource::Env("MISSING".into()), "acc", &secrets, env)
            .unwrap_err();
        assert!(err.contains("MISSING"), "{err}");
    }

    struct Broken;
    impl SecretStore for Broken {
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            Err("locked".into())
        }
        fn set(&self, _: &str, _: &str) -> Result<(), String> {
            Err("locked".into())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Err("locked".into())
        }
    }

    #[test]
    fn keychain_errors_are_explained() {
        let err = resolve_password(&PasswordSource::Keyring, "a", &Broken, |_| None).unwrap_err();
        assert!(err.contains("keychain") && err.contains("locked"), "{err}");
        assert!(Broken.set("a", "b").is_err() && Broken.delete("a").is_err());
    }
}

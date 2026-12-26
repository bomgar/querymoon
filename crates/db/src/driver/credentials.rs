//! What a session logs in with (decision record 0050): a fixed password, or
//! short-lived tokens that a session replaces when the server rejects them. A
//! session opens connections as long as it lives (execution, reconnects,
//! `KILL QUERY`), so it keeps the [`Credentials`], not a password.

use super::{ConnectError, DbError};
use futures_util::future::BoxFuture;
use std::fmt;
use std::sync::Arc;

/// Whether connecting may involve the user (ask for a password, run a
/// password command).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asking {
    /// Background work (live checks, completion): never.
    Never,
    /// An action the user started.
    User,
}

/// Hands out short-lived passwords for one login (user, host and port).
pub trait TokenSource: Send + Sync {
    /// The token in memory, if any. Never obtains one.
    fn known(&self) -> Option<String>;

    /// A token other than `rejected`: the one in memory, or a new one (which
    /// may take minutes, e.g. for a browser login).
    ///
    /// # Errors
    ///
    /// Why there is no token, phrased for users.
    fn fetch(&self, rejected: Option<String>) -> BoxFuture<'_, Result<String, String>>;

    /// Drops `rejected` from memory, unless it was replaced meanwhile.
    fn forget(&self, rejected: &str);
}

/// What a session logs in with, for every connection it opens.
#[derive(Clone)]
pub enum Credentials {
    /// A password, or `None` to connect without one.
    Password(Option<String>),
    Tokens(Arc<dyn TokenSource>),
}

impl From<Option<String>> for Credentials {
    fn from(password: Option<String>) -> Self {
        Self::Password(password)
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Password(None) => "None",
            Self::Password(Some(_)) => "<redacted>",
            Self::Tokens(_) => "<tokens>",
        })
    }
}

/// One try to log in.
pub(super) struct Attempt {
    password: Option<String>,
    /// The token before this one was rejected: there is no third.
    last: bool,
}

impl Attempt {
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }
}

impl Credentials {
    /// The first attempt to log in. Background work gets an error that counts
    /// as a rejected login while no token is known.
    pub(super) async fn first(&self, asking: Asking) -> Result<Attempt, ConnectError> {
        let password = match self {
            Self::Password(password) => password.clone(),
            Self::Tokens(source) => Some(match (source.known(), asking) {
                (Some(token), _) => token,
                (None, Asking::User) => source.fetch(None).await.map_err(DbError)?,
                (None, Asking::Never) => {
                    return Err(ConnectError {
                        message: "waiting for the password command".into(),
                        auth_failed: false,
                        login_rejected: true,
                    });
                }
            }),
        };
        Ok(Attempt {
            password,
            last: false,
        })
    }

    /// What to try after `attempt` failed with `err`: another token, once, if
    /// the server rejected this one and the user started the action.
    /// Otherwise the error stands; a rejected token is forgotten.
    pub(super) async fn after(
        &self,
        attempt: Attempt,
        err: ConnectError,
        asking: Asking,
    ) -> Result<Attempt, ConnectError> {
        let (Self::Tokens(source), true, Some(rejected)) =
            (self, err.login_rejected, attempt.password)
        else {
            return Err(err);
        };
        if attempt.last || asking == Asking::Never {
            source.forget(&rejected);
            return Err(err);
        }
        let token = source.fetch(Some(rejected)).await.map_err(DbError)?;
        Ok(Attempt {
            password: Some(token),
            last: true,
        })
    }

    /// Obtains a token if none is known (the last one was rejected), for a
    /// caller that logs in later with [`Asking::Never`].
    ///
    /// # Errors
    ///
    /// There is no token, phrased for users.
    pub(super) async fn renew(&self) -> Result<(), DbError> {
        self.first(Asking::User).await?;
        Ok(())
    }

    /// Whether the password is a token (see [`TokenSource`]).
    pub(super) fn is_token(&self) -> bool {
        matches!(self, Self::Tokens(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Hands out `t1`, `t2`, ...
    #[derive(Default)]
    struct Counting {
        known: Mutex<Option<String>>,
        fetched: Mutex<usize>,
    }

    impl TokenSource for Counting {
        fn known(&self) -> Option<String> {
            self.known.lock().unwrap().clone()
        }

        fn fetch(&self, _: Option<String>) -> BoxFuture<'_, Result<String, String>> {
            let mut fetched = self.fetched.lock().unwrap();
            *fetched += 1;
            let token = format!("t{fetched}");
            *self.known.lock().unwrap() = Some(token.clone());
            Box::pin(async move { Ok(token) })
        }

        fn forget(&self, rejected: &str) {
            let mut known = self.known.lock().unwrap();
            if known.as_deref() == Some(rejected) {
                *known = None;
            }
        }
    }

    fn error(login_rejected: bool) -> ConnectError {
        ConnectError {
            message: "no".into(),
            auth_failed: login_rejected,
            login_rejected,
        }
    }

    /// Logs in where only `accepted` works; the passwords tried and the result.
    async fn log_in(
        credentials: &Credentials,
        asking: Asking,
        accepted: &str,
        rejected: bool,
    ) -> (Vec<Option<String>>, Result<(), ConnectError>) {
        let mut tried = Vec::new();
        let mut attempt = match credentials.first(asking).await {
            Ok(attempt) => attempt,
            Err(err) => return (tried, Err(err)),
        };
        loop {
            tried.push(attempt.password().map(str::to_owned));
            if attempt.password() == Some(accepted) {
                return (tried, Ok(()));
            }
            attempt = match credentials.after(attempt, error(rejected), asking).await {
                Ok(attempt) => attempt,
                Err(err) => return (tried, Err(err)),
            };
        }
    }

    fn tokens() -> (Arc<Counting>, Credentials) {
        let source = Arc::new(Counting::default());
        (Arc::clone(&source), Credentials::Tokens(source))
    }

    #[tokio::test]
    async fn a_fixed_password_is_tried_once() {
        let password = Credentials::from(Some("pw".to_owned()));
        let (tried, result) = log_in(&password, Asking::User, "other", true).await;
        assert_eq!(tried, [Some("pw".to_owned())]);
        assert_eq!(result, Err(error(true)));
        assert!(!password.is_token());
    }

    #[tokio::test]
    async fn a_rejected_token_is_replaced_once() {
        let (source, credentials) = tokens();
        let (tried, result) = log_in(&credentials, Asking::User, "t2", true).await;
        assert_eq!(tried, [Some("t1".to_owned()), Some("t2".to_owned())]);
        assert_eq!(result, Ok(()));
        // Reused while it works.
        let (tried, _) = log_in(&credentials, Asking::User, "t2", true).await;
        assert_eq!(tried, [Some("t2".to_owned())]);
        // The second rejection is the server's error, and that token is gone.
        let (tried, result) = log_in(&credentials, Asking::User, "never", true).await;
        assert_eq!(tried, [Some("t2".to_owned()), Some("t3".to_owned())]);
        assert_eq!(result, Err(error(true)));
        assert_eq!(source.known(), None);
    }

    #[tokio::test]
    async fn other_failures_keep_the_token() {
        let (source, credentials) = tokens();
        let (tried, result) = log_in(&credentials, Asking::User, "never", false).await;
        assert_eq!(tried.len(), 1);
        assert_eq!(result, Err(error(false)));
        assert_eq!(source.known().as_deref(), Some("t1"));
    }

    #[tokio::test]
    async fn background_work_only_uses_a_known_token() {
        let (source, credentials) = tokens();
        let (tried, result) = log_in(&credentials, Asking::Never, "t1", true).await;
        assert_eq!(tried, Vec::new());
        assert!(result.unwrap_err().login_rejected);
        credentials.renew().await.unwrap();
        let (_, result) = log_in(&credentials, Asking::Never, "t1", true).await;
        assert_eq!(result, Ok(()));
        // Rejected: forgotten, so the next action of the user gets a new one.
        let (tried, result) = log_in(&credentials, Asking::Never, "t2", true).await;
        assert_eq!(tried.len(), 1);
        assert!(result.is_err());
        assert_eq!(source.known(), None);
        assert_eq!(*source.fetched.lock().unwrap(), 1);
    }

    #[test]
    fn debug_output_shows_no_password() {
        let (_, tokens) = tokens();
        for (credentials, shown) in [
            (Credentials::from(None), "None"),
            (Credentials::from(Some("pw".to_owned())), "<redacted>"),
            (tokens, "<tokens>"),
        ] {
            assert_eq!(format!("{credentials:?}"), shown);
        }
    }
}

//! Passwords the user types in the app (decision record 0028): asking the
//! frontend for one, and keeping answers in memory until the app quits.
//!
//! The backend cannot show a dialog itself; it emits a [`PasswordRequest`] and
//! waits until the frontend answers (command `password_answer`). Several
//! actions waiting for the same connection share one request, so one dialog.

use querymoon_db::config::ConnectionId;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::oneshot;

/// Tauri event carrying a [`PasswordRequest`].
pub const PASSWORD_REQUEST_EVENT: &str = "password-request";

/// Why an action waiting for a password fails when the dialog is cancelled.
pub const NO_PASSWORD: &str = "no password given";

/// What a password request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Purpose {
    /// A session of the saved connection: the answer is kept for it.
    Session,
    /// A test of the connection dialog's form, which may be unsaved: the test
    /// keeps the answer itself.
    Test,
}

/// Asks the user for a connection's password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PasswordRequest {
    /// Identifies the request in the answer.
    pub request_id: u64,
    pub connection_id: String,
    /// The connection's name for users.
    pub label: String,
    /// Who connects where, e.g. `me@db.example.com:5432/app`.
    pub target: String,
    /// The previous password was rejected by the server.
    pub wrong: bool,
    /// What the password is for (backend only).
    #[serde(skip)]
    pub purpose: Purpose,
    /// Whether the answer may be saved in the keychain (only for a connection
    /// whose source is the keychain), and whether that is ticked to begin with.
    pub can_save: bool,
    pub save: bool,
}

/// Where a request is shown (the Tauri glue emits it to the webview).
pub type RequestSink = Arc<dyn Fn(PasswordRequest) + Send + Sync>;

struct Pending {
    request: PasswordRequest,
    /// Requests with the same key share one dialog.
    key: (ConnectionId, Purpose),
    waiters: Vec<oneshot::Sender<Option<String>>>,
}

/// Open password requests and the passwords kept in memory.
#[derive(Default)]
pub struct Passwords {
    /// Per connection: the server it was entered for, and the password.
    known: Mutex<HashMap<ConnectionId, (String, String)>>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_id: Mutex<u64>,
    sink: Mutex<Option<RequestSink>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Passwords {
    /// Where requests go from now on.
    pub fn set_sink(&self, sink: RequestSink) {
        *lock(&self.sink) = Some(sink);
    }

    /// The password kept for a connection, if it was entered for `server` (a
    /// password never goes to a server it was not typed for, e.g. after the
    /// connection's host was changed).
    #[must_use]
    pub fn known(&self, id: &ConnectionId, server: &str) -> Option<String> {
        lock(&self.known)
            .get(id)
            .filter(|(kept_for, _)| kept_for == server)
            .map(|(_, password)| password.clone())
    }

    /// Keeps a password for `server` until the app quits (or
    /// [`forget`](Self::forget)).
    pub fn keep(&self, id: &ConnectionId, server: &str, password: String) {
        lock(&self.known).insert(id.clone(), (server.to_owned(), password));
    }

    /// Drops a kept password (it was wrong, or the connection changed).
    pub fn forget(&self, id: &ConnectionId) {
        lock(&self.known).remove(id);
    }

    /// Requests not answered yet (e.g. for a frontend that loaded after they
    /// were emitted), oldest first.
    #[must_use]
    pub fn pending(&self) -> Vec<PasswordRequest> {
        let mut requests: Vec<_> = lock(&self.pending)
            .values()
            .map(|p| p.request.clone())
            .collect();
        requests.sort_by_key(|r| r.request_id);
        requests
    }

    /// The open request with this id.
    #[must_use]
    pub fn request(&self, request_id: u64) -> Option<PasswordRequest> {
        lock(&self.pending)
            .get(&request_id)
            .map(|p| p.request.clone())
    }

    /// Asks for a password and waits for the answer. A request for the same
    /// connection (and the same purpose) that is still open is joined
    /// instead of showing a second dialog; the request's id is assigned here.
    ///
    /// # Errors
    ///
    /// [`NO_PASSWORD`] when the dialog is cancelled or cannot be shown.
    pub async fn ask(
        &self,
        id: &ConnectionId,
        mut request: PasswordRequest,
    ) -> Result<String, String> {
        let (tx, rx) = oneshot::channel();
        let key = (id.clone(), request.purpose);
        let emit = {
            let mut pending = lock(&self.pending);
            if let Some(open) = pending.values_mut().find(|p| p.key == key) {
                // A new failure shows in the open dialog only by its next request.
                open.waiters.push(tx);
                None
            } else {
                let mut next = lock(&self.next_id);
                *next += 1;
                request.request_id = *next;
                pending.insert(
                    request.request_id,
                    Pending {
                        request: request.clone(),
                        key,
                        waiters: vec![tx],
                    },
                );
                Some(request)
            }
        };
        if let Some(request) = emit {
            let sink = lock(&self.sink).clone();
            let Some(sink) = sink else {
                self.answer(request.request_id, None);
                return Err(NO_PASSWORD.into());
            };
            sink(request);
        }
        rx.await
            .ok()
            .flatten()
            .ok_or_else(|| NO_PASSWORD.to_owned())
    }

    /// Answers a request: `None` cancels it. Every action waiting for it gets
    /// the answer. Unknown (already answered) requests are ignored.
    pub fn answer(&self, request_id: u64, password: Option<&str>) {
        let Some(open) = lock(&self.pending).remove(&request_id) else {
            return;
        };
        for waiter in open.waiters {
            let _ = waiter.send(password.map(str::to_owned));
        }
    }

    /// Cancels open requests of a connection (e.g. it was deleted).
    pub fn cancel(&self, id: &ConnectionId) {
        let ids: Vec<u64> = lock(&self.pending)
            .iter()
            .filter(|(_, p)| &p.key.0 == id)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in ids {
            self.answer(request_id, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: &str) -> ConnectionId {
        ConnectionId::new(raw).unwrap()
    }

    fn request(connection: &str, purpose: Purpose) -> PasswordRequest {
        PasswordRequest {
            request_id: 0,
            connection_id: connection.into(),
            label: connection.into(),
            target: format!("u@h:5432/{connection}"),
            wrong: false,
            purpose,
            can_save: false,
            save: false,
        }
    }

    /// A sink that records requests.
    fn recording(passwords: &Passwords) -> Arc<Mutex<Vec<PasswordRequest>>> {
        let seen: Arc<Mutex<Vec<PasswordRequest>>> = Arc::default();
        let sink = Arc::clone(&seen);
        passwords.set_sink(Arc::new(move |r| lock(&sink).push(r)));
        seen
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn waiters_for_one_connection_share_a_dialog() {
        let passwords = Arc::new(Passwords::default());
        let seen = recording(&passwords);
        let ask = |connection: &'static str, purpose: Purpose| {
            let passwords = Arc::clone(&passwords);
            tokio::spawn(async move {
                passwords
                    .ask(&id(connection), request(connection, purpose))
                    .await
            })
        };
        let first = ask("pg", Purpose::Session);
        let second = ask("pg", Purpose::Session);
        let other = ask("other", Purpose::Session);
        let test = ask("pg", Purpose::Test);
        settle().await;
        let requests = lock(&seen).clone();
        assert_eq!(requests.len(), 3, "{requests:?}");
        assert_eq!(passwords.pending(), requests);
        let pg = requests
            .iter()
            .find(|r| r.connection_id == "pg" && r.purpose == Purpose::Session)
            .unwrap();
        assert_eq!(passwords.request(pg.request_id).as_ref(), Some(pg));
        passwords.answer(pg.request_id, Some("s3cret"));
        assert_eq!(first.await.unwrap(), Ok("s3cret".into()));
        assert_eq!(second.await.unwrap(), Ok("s3cret".into()));
        // Answering twice is harmless.
        passwords.answer(pg.request_id, None);
        // Cancelling a connection cancels its open requests only.
        passwords.cancel(&id("pg"));
        assert_eq!(test.await.unwrap(), Err(NO_PASSWORD.into()));
        assert_eq!(passwords.pending().len(), 1);
        let other_id = passwords.pending()[0].request_id;
        passwords.answer(other_id, None);
        assert_eq!(other.await.unwrap(), Err(NO_PASSWORD.into()));
        assert_eq!(passwords.pending(), Vec::new());
        assert_eq!(passwords.request(other_id), None);
    }

    #[tokio::test]
    async fn without_a_frontend_nothing_waits() {
        let passwords = Passwords::default();
        assert_eq!(
            passwords
                .ask(&id("pg"), request("pg", Purpose::Session))
                .await,
            Err(NO_PASSWORD.into())
        );
        assert_eq!(passwords.pending(), Vec::new());
    }

    #[test]
    fn kept_passwords_can_be_forgotten() {
        let passwords = Passwords::default();
        assert_eq!(passwords.known(&id("pg"), "u@h:1"), None);
        passwords.keep(&id("pg"), "u@h:1", "a".into());
        assert_eq!(passwords.known(&id("pg"), "u@h:1").as_deref(), Some("a"));
        // Not for another server.
        assert_eq!(passwords.known(&id("pg"), "u@other:1"), None);
        passwords.forget(&id("pg"));
        assert_eq!(passwords.known(&id("pg"), "u@h:1"), None);
    }

    #[test]
    fn requests_serialize_for_the_frontend() {
        let json = serde_json::to_value(PasswordRequest {
            can_save: true,
            ..request("pg", Purpose::Session)
        })
        .unwrap();
        assert_eq!(json["connectionId"], "pg");
        assert_eq!(json["requestId"], 0);
        assert_eq!(json["canSave"], true);
        // Backend-only.
        assert!(json.get("purpose").is_none());
    }
}

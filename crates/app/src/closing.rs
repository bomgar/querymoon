//! Closing the app without losing edits: a close or quit request first asks
//! about open transactions (decision record 0027), then lets Neovim save its
//! modified buffers and quit (decision record 0024). An exit that skipped the
//! request (on macOS, Quit from the Dock or logging out) gets a last save.

use querymoon_nvim::session::QuitOutcome;
use std::sync::{Arc, Mutex, PoisonError};

/// Where the app is on its way to closing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Open,
    /// Neovim is saving; further requests wait for the outcome.
    Saving,
    /// Saved (or given up on Neovim): close and exit requests go through.
    Closing,
}

/// What to do with one close or exit request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseStep {
    /// Let it happen.
    Allow,
    /// Prevent it and start saving.
    Save,
    /// Prevent it; saving is already in progress.
    Wait,
    /// Prevent it and ask what to do with the open transactions; the frontend
    /// ends them and requests the exit again.
    Ask,
}

/// Turns window close and app exit requests into "save, then close".
#[derive(Debug, Default)]
pub struct CloseGuard {
    phase: Mutex<Phase>,
}

impl CloseGuard {
    /// Decides about a close or exit request.
    pub fn request(&self, transactions_open: bool) -> CloseStep {
        let mut phase = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
        match *phase {
            Phase::Open if transactions_open => CloseStep::Ask,
            Phase::Open => {
                *phase = Phase::Saving;
                CloseStep::Save
            }
            Phase::Saving => CloseStep::Wait,
            Phase::Closing => CloseStep::Allow,
        }
    }

    /// Records how saving ended; returns whether the app may close now.
    pub fn finish(&self, outcome: &QuitOutcome) -> bool {
        let may_close = outcome.may_close();
        if may_close {
            tracing::info!(sensitive = %outcome.describe(), "closing the application");
        } else {
            tracing::warn!(sensitive = %outcome.describe(), "not closing because Neovim could not save");
        }
        if matches!(outcome, QuitOutcome::NoAnswer(_)) {
            tracing::warn!("closing without saving; unsaved changes remain in Neovim's swap files");
        }
        *self.phase.lock().unwrap_or_else(PoisonError::into_inner) = if may_close {
            Phase::Closing
        } else {
            Phase::Open
        };
        may_close
    }

    /// The app's final exit: if nothing saved yet (the exit skipped the close
    /// request), runs `save` and returns its outcome. No question can be asked
    /// at this point; what Neovim could not save stays in its swap files.
    pub async fn last_save<F>(&self, save: F) -> Option<QuitOutcome>
    where
        F: Future<Output = QuitOutcome>,
    {
        {
            let mut phase = self.phase.lock().unwrap_or_else(PoisonError::into_inner);
            if *phase == Phase::Closing {
                return None;
            }
            *phase = Phase::Closing;
        }
        tracing::warn!("exiting without a close request; saving first");
        let outcome = save.await;
        if matches!(outcome, QuitOutcome::NotRunning | QuitOutcome::Quit(_)) {
            tracing::info!("exiting: {}", outcome.describe());
        } else {
            tracing::warn!(
                sensitive = %outcome.describe(), "exiting with unsaved changes in Neovim's swap files"
            );
        }
        Some(outcome)
    }

    /// Handles a close or exit request: returns true if it may proceed now.
    /// Otherwise the caller prevents it; with open transactions `ask` runs; if
    /// saving starts, `save` runs in the background and then `close` (when the
    /// app may close) or `stay`.
    pub fn on_request<F>(
        self: &Arc<Self>,
        transactions_open: bool,
        ask: impl FnOnce(),
        save: F,
        close: impl FnOnce() + Send + 'static,
        stay: impl FnOnce() + Send + 'static,
    ) -> bool
    where
        F: Future<Output = QuitOutcome> + Send + 'static,
    {
        match self.request(transactions_open) {
            CloseStep::Allow => true,
            CloseStep::Wait => false,
            CloseStep::Ask => {
                ask();
                false
            }
            CloseStep::Save => {
                let guard = Arc::clone(self);
                tauri::async_runtime::spawn(async move {
                    let outcome = save.await;
                    if guard.finish(&outcome) {
                        close();
                    } else {
                        stay();
                    }
                });
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use querymoon_nvim::session::{ExitInfo, UnsavedBuffer};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::oneshot;

    fn unsaved() -> QuitOutcome {
        QuitOutcome::Unsaved(vec![UnsavedBuffer {
            name: "[No Name] (buffer 1)".into(),
            reason: "has no file name".into(),
        }])
    }

    #[test]
    fn requests_wait_while_saving_and_pass_once_closing() {
        let guard = CloseGuard::default();
        assert_eq!(guard.request(false), CloseStep::Save);
        assert_eq!(guard.request(false), CloseStep::Wait);
        assert!(guard.finish(&QuitOutcome::Quit(ExitInfo {
            code: Some(0),
            signal: None
        })));
        assert_eq!(guard.request(false), CloseStep::Allow);
        assert_eq!(guard.request(false), CloseStep::Allow);
    }

    #[test]
    fn a_refused_save_keeps_the_app_open_and_allows_trying_again() {
        let guard = CloseGuard::default();
        assert_eq!(guard.request(false), CloseStep::Save);
        assert!(!guard.finish(&unsaved()));
        assert_eq!(guard.request(false), CloseStep::Save);
        assert!(!guard.finish(&QuitOutcome::Prompt));
        assert_eq!(guard.request(false), CloseStep::Save);
        assert!(guard.finish(&QuitOutcome::NoAnswer("timeout".into())));
        assert_eq!(guard.request(false), CloseStep::Allow);
    }

    async fn run(outcome: QuitOutcome) -> (bool, &'static str) {
        let guard = Arc::new(CloseGuard::default());
        let (done, result) = oneshot::channel();
        let done = Arc::new(Mutex::new(Some(done)));
        let on_close = Arc::clone(&done);
        let saves = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&saves);
        let allowed = guard.on_request(
            false,
            || panic!("asked"),
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                outcome
            },
            move || {
                let _ = on_close.lock().unwrap().take().unwrap().send("close");
            },
            move || {
                let _ = done.lock().unwrap().take().unwrap().send("stay");
            },
        );
        let what = result.await.unwrap();
        assert_eq!(saves.load(Ordering::SeqCst), 1);
        (allowed, what)
    }

    #[tokio::test]
    async fn closes_after_saving() {
        assert_eq!(run(QuitOutcome::NotRunning).await, (false, "close"));
    }

    #[tokio::test]
    async fn stays_when_changes_would_be_lost() {
        assert_eq!(run(unsaved()).await, (false, "stay"));
    }

    #[tokio::test]
    async fn the_request_after_saving_goes_through() {
        let guard = Arc::new(CloseGuard::default());
        let (tx, rx) = oneshot::channel();
        let (release, gate) = oneshot::channel::<()>();
        assert!(!guard.on_request(
            false,
            || {},
            async {
                let _ = gate.await;
                QuitOutcome::NotRunning
            },
            move || {
                let _ = tx.send(());
            },
            || {}
        ));
        // A second request while saving is prevented without saving again.
        assert!(!guard.on_request(
            true,
            || panic!("asked while saving"),
            async { panic!("saved twice") },
            || {},
            || {}
        ));
        release.send(()).unwrap();
        rx.await.unwrap();
        assert!(guard.on_request(
            true,
            || panic!("asked after saving"),
            async { panic!("saved again") },
            || {},
            || {}
        ));
    }

    #[tokio::test]
    async fn an_exit_without_a_close_request_saves_once() {
        let guard = CloseGuard::default();
        let saved = guard.last_save(async { QuitOutcome::NotRunning }).await;
        assert_eq!(saved, Some(QuitOutcome::NotRunning));
        assert_eq!(guard.last_save(async { panic!("saved twice") }).await, None);
        assert_eq!(guard.request(false), CloseStep::Allow);
    }

    #[tokio::test]
    async fn an_exit_while_saving_or_after_a_refusal_saves_again() {
        let guard = CloseGuard::default();
        assert_eq!(guard.request(false), CloseStep::Save);
        assert_eq!(
            guard.last_save(async { unsaved() }).await,
            Some(unsaved()),
            "saving"
        );
        let guard = CloseGuard::default();
        assert_eq!(guard.request(false), CloseStep::Save);
        assert!(!guard.finish(&unsaved()));
        assert_eq!(
            guard.last_save(async { QuitOutcome::Prompt }).await,
            Some(QuitOutcome::Prompt),
            "refused"
        );
    }

    #[tokio::test]
    async fn the_exit_after_saving_does_not_save_again() {
        let guard = CloseGuard::default();
        assert_eq!(guard.request(false), CloseStep::Save);
        assert!(guard.finish(&QuitOutcome::NotRunning));
        assert_eq!(guard.last_save(async { panic!("saved again") }).await, None);
    }

    #[test]
    fn open_transactions_are_asked_about_before_saving() {
        let guard = Arc::new(CloseGuard::default());
        assert_eq!(guard.request(true), CloseStep::Ask);
        assert_eq!(guard.request(true), CloseStep::Ask, "asked again");
        let mut asked = false;
        assert!(!guard.on_request(
            true,
            || asked = true,
            async { panic!("saved with open transactions") },
            || {},
            || {}
        ));
        assert!(asked);
        // Once they are ended, the next request saves.
        assert_eq!(guard.request(false), CloseStep::Save);
    }
}

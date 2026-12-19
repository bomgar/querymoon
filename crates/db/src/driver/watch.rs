//! Remembers whether a transaction lives on a session's execution connection,
//! so losing that connection loses the transaction visibly (#103): the server
//! rolls it back, and until it is rolled back here too the session reports
//! [`TransactionState::Lost`] and refuses to run anything (like a failed
//! transaction), instead of quietly reconnecting as if nothing had happened.

use super::{DbError, LOST_TRANSACTION, TransactionState};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Default)]
pub(super) struct TransactionWatch {
    /// A transaction was open on the execution connection, as last known.
    open: AtomicBool,
    /// The execution connection was lost while a transaction was open on it.
    lost: AtomicBool,
}

impl TransactionWatch {
    /// The database reported `state` on the execution connection.
    pub(super) fn observed(&self, state: TransactionState) {
        self.open
            .store(state != TransactionState::Idle, Ordering::SeqCst);
    }

    /// A transaction statement (`begin`, `commit`, `rollback`) succeeded.
    pub(super) fn ended_or_begun(&self, sql: &str) {
        self.open.store(sql == "begin", Ordering::SeqCst);
    }

    /// The execution connection is gone: its transaction, if any, is lost.
    pub(super) fn connection_lost(&self) {
        if self.open.swap(false, Ordering::SeqCst) {
            self.lost.store(true, Ordering::SeqCst);
        }
    }

    /// [`TransactionState::Lost`] while a lost transaction is not rolled back.
    pub(super) fn lost(&self) -> Option<TransactionState> {
        self.lost
            .load(Ordering::SeqCst)
            .then_some(TransactionState::Lost)
    }

    /// Refuses to use the execution connection while a transaction is lost.
    pub(super) fn refuse(&self) -> Result<(), DbError> {
        match self.lost() {
            Some(_) => Err(DbError(LOST_TRANSACTION.into())),
            None => Ok(()),
        }
    }

    /// A transaction statement while a transaction is lost: `rollback` ends
    /// the lost transaction (the server rolled it back), anything else is
    /// refused. `None` when no transaction is lost.
    pub(super) fn end_lost(&self, sql: &str) -> Option<Result<(), DbError>> {
        self.lost()?;
        Some(if sql == "rollback" {
            self.lost.store(false, Ordering::SeqCst);
            Ok(())
        } else {
            Err(DbError(LOST_TRANSACTION.into()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_lost_with_a_transaction_stays_lost_until_rolled_back() {
        let watch = TransactionWatch::default();
        // Lost without a transaction: nothing to report.
        watch.connection_lost();
        assert_eq!(watch.lost(), None);
        assert!(watch.refuse().is_ok());
        assert!(watch.end_lost("commit").is_none());

        watch.ended_or_begun("begin");
        watch.connection_lost();
        assert_eq!(watch.lost(), Some(TransactionState::Lost));
        // However often it is asked, and whatever is tried, until rollback.
        watch.connection_lost();
        assert_eq!(watch.lost(), Some(TransactionState::Lost));
        assert_eq!(watch.refuse().unwrap_err().0, LOST_TRANSACTION);
        assert_eq!(
            watch.end_lost("commit").unwrap().unwrap_err().0,
            LOST_TRANSACTION
        );
        assert!(watch.end_lost("begin").unwrap().is_err());
        assert_eq!(watch.lost(), Some(TransactionState::Lost));
        assert!(watch.end_lost("rollback").unwrap().is_ok());
        assert_eq!(watch.lost(), None);
        assert!(watch.refuse().is_ok());
    }

    #[test]
    fn follows_the_reported_state() {
        let watch = TransactionWatch::default();
        watch.observed(TransactionState::Failed);
        watch.connection_lost();
        assert_eq!(watch.lost(), Some(TransactionState::Lost));
        watch.end_lost("rollback");
        watch.observed(TransactionState::Active);
        watch.observed(TransactionState::Idle);
        watch.connection_lost();
        assert_eq!(watch.lost(), None);
        watch.ended_or_begun("begin");
        watch.ended_or_begun("commit");
        watch.connection_lost();
        assert_eq!(watch.lost(), None);
    }
}

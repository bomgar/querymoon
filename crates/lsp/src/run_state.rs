//! The state of each statement of a run, for the editor's sign column
//! (decision record 0033): the server sends it to the client as the
//! `querymoon/runState` notification whenever a statement's state changes.

use crate::diagnostics::remap;
use crate::execute::{PlannedStatement, RunOutcome};
use crate::position::{Encoding, position_of};
use serde::{Deserialize, Serialize};
use tower_lsp_server::ls_types::Range;
use tower_lsp_server::ls_types::notification::Notification;

/// What happened to one statement of a run so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatementState {
    /// Part of the run, not started yet.
    Queued,
    /// Executing.
    Running,
    /// Finished without error.
    Ok,
    /// Finished with an error.
    Failed,
    /// Cancelled, or not reached (after a failure or a cancel).
    Skipped,
}

/// One statement of a run: where it is and its state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatementRunState {
    /// Where the statement is in the document; `None` if it was edited away
    /// before the run started.
    pub range: Option<Range>,
    pub state: StatementState,
}

/// Parameters of the `querymoon/runState` notification: every statement of a
/// run, in run order. A client shows the latest run (highest `run`) of a
/// document and places its marks from the first notification of a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStateParams {
    pub uri: String,
    /// Identifies the run; later runs have higher ids.
    pub run: u64,
    pub statements: Vec<StatementRunState>,
}

/// The `querymoon/runState` notification.
pub enum RunStateNotification {}

impl Notification for RunStateNotification {
    type Params = RunStateParams;
    const METHOD: &'static str = "querymoon/runState";
}

/// Follows a run's statements from the executor's progress and outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTracker {
    states: Vec<StatementState>,
    started: bool,
}

impl RunTracker {
    /// A run of `count` statements, all queued.
    #[must_use]
    pub fn new(count: usize) -> Self {
        Self {
            states: vec![StatementState::Queued; count],
            started: false,
        }
    }

    /// Whether a statement has started: only then the run was accepted.
    #[must_use]
    pub fn has_started(&self) -> bool {
        self.started
    }

    #[must_use]
    pub fn states(&self) -> &[StatementState] {
        &self.states
    }

    /// Statement `index` starts; earlier ones have finished without error
    /// (statements run in order and a failure ends the run).
    pub fn started(&mut self, index: usize) {
        if index >= self.states.len() {
            return;
        }
        self.started = true;
        for state in &mut self.states[..index] {
            if matches!(state, StatementState::Queued | StatementState::Running) {
                *state = StatementState::Ok;
            }
        }
        self.states[index] = StatementState::Running;
    }

    /// The run ended with `outcome`.
    pub fn finished(&mut self, outcome: &RunOutcome) {
        match outcome {
            RunOutcome::Completed => self.states.fill(StatementState::Ok),
            // The outcome knows best: progress may have run ahead of it.
            RunOutcome::Failed { index, .. } => {
                for (i, state) in self.states.iter_mut().enumerate() {
                    *state = match i.cmp(index) {
                        std::cmp::Ordering::Less => StatementState::Ok,
                        std::cmp::Ordering::Equal => StatementState::Failed,
                        std::cmp::Ordering::Greater => StatementState::Skipped,
                    };
                }
            }
            RunOutcome::Cancelled | RunOutcome::Rejected(_) => {
                for state in self
                    .states
                    .iter_mut()
                    .filter(|s| matches!(s, StatementState::Queued | StatementState::Running))
                {
                    *state = StatementState::Skipped;
                }
            }
        }
    }

    /// Whether the client hears about a run that ended with `outcome`: a run
    /// that was rejected before any statement started leaves the signs of the
    /// previous run alone (it may still be running, e.g. "already running").
    #[must_use]
    pub fn reported(&self, outcome: &RunOutcome) -> bool {
        self.started || !matches!(outcome, RunOutcome::Rejected(_))
    }

    /// The notification for the current states. `ranges` are the statements'
    /// ranges (see [`ranges`]).
    #[must_use]
    pub fn params(&self, uri: &str, run: u64, ranges: &[Option<Range>]) -> RunStateParams {
        RunStateParams {
            uri: uri.to_owned(),
            run,
            statements: self
                .states
                .iter()
                .enumerate()
                .map(|(i, state)| StatementRunState {
                    range: ranges.get(i).copied().flatten(),
                    state: *state,
                })
                .collect(),
        }
    }
}

/// Where the planned statements are in `current` (the document's text now),
/// as LSP ranges; `planned_text` is the text they were planned in. A statement
/// edited since then has no range.
#[must_use]
pub fn ranges(
    planned: &[PlannedStatement],
    planned_text: &str,
    current: &str,
    encoding: Encoding,
) -> Vec<Option<Range>> {
    planned
        .iter()
        .map(|statement| {
            let range = statement.start..statement.start + statement.sql.len();
            remap(&range, planned_text, current).map(|r| Range {
                start: position_of(current, r.start, encoding),
                end: position_of(current, r.end, encoding),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use StatementState::{Failed, Ok, Queued, Running, Skipped};
    use tower_lsp_server::ls_types::Position;

    fn planned(text: &str, sql: &str) -> PlannedStatement {
        PlannedStatement {
            original: sql.to_owned(),
            sql: sql.to_owned(),
            start: text.find(sql).unwrap(),
        }
    }

    #[test]
    fn statements_start_in_order() {
        let mut run = RunTracker::new(3);
        assert_eq!(run.states(), [Queued, Queued, Queued]);
        assert!(!run.has_started());
        run.started(0);
        assert_eq!(run.states(), [Running, Queued, Queued]);
        run.started(2);
        assert_eq!(run.states(), [Ok, Ok, Running]);
        assert!(run.has_started());
        run.started(7); // Out of range: ignored.
        assert_eq!(run.states(), [Ok, Ok, Running]);
        run.finished(&RunOutcome::Completed);
        assert_eq!(run.states(), [Ok, Ok, Ok]);
    }

    #[test]
    fn a_failure_skips_the_rest() {
        let mut run = RunTracker::new(4);
        run.started(1);
        run.finished(&RunOutcome::Failed {
            index: 1,
            message: "boom".into(),
            position: None,
        });
        assert_eq!(run.states(), [Ok, Failed, Skipped, Skipped]);

        // Progress ahead of the outcome: the outcome wins.
        let mut run = RunTracker::new(3);
        run.started(2);
        run.finished(&RunOutcome::Failed {
            index: 0,
            message: "boom".into(),
            position: None,
        });
        assert_eq!(run.states(), [Failed, Skipped, Skipped]);
    }

    #[test]
    fn cancelled_and_rejected_runs_skip_what_did_not_finish() {
        let mut run = RunTracker::new(3);
        run.started(1);
        run.finished(&RunOutcome::Cancelled);
        assert_eq!(run.states(), [Ok, Skipped, Skipped]);

        let mut run = RunTracker::new(2);
        run.finished(&RunOutcome::Rejected("busy".into()));
        assert_eq!(run.states(), [Skipped, Skipped]);
    }

    #[test]
    fn only_rejected_runs_that_never_started_go_unreported() {
        let rejected = RunOutcome::Rejected("busy".into());
        let mut run = RunTracker::new(1);
        assert!(!run.reported(&rejected));
        assert!(run.reported(&RunOutcome::Cancelled));
        run.started(0);
        assert!(run.reported(&rejected));
    }

    #[test]
    fn ranges_follow_edits_around_the_statements() {
        let text = "select 1;\nselect 'ä';\nselect 3;";
        let statements = [
            planned(text, "select 1"),
            planned(text, "select 'ä'"),
            planned(text, "select 3"),
        ];
        let pos = |line, character| Position { line, character };
        let same = ranges(&statements, text, text, Encoding::Utf16);
        assert_eq!(
            same[1],
            Some(Range {
                start: pos(1, 0),
                end: pos(1, 10)
            })
        );
        assert_eq!(
            same[2],
            Some(Range {
                start: pos(2, 0),
                end: pos(2, 8)
            })
        );
        // Bytes in UTF-8: 'ä' takes two.
        let utf8 = ranges(&statements, text, text, Encoding::Utf8);
        assert_eq!(utf8[1].unwrap().end, pos(1, 11));

        // A line inserted above moves them; the edited statement has no range.
        let edited = "-- new\nselect 1;\nselect 'ä';\nselect 33;";
        let moved = ranges(&statements, text, edited, Encoding::Utf16);
        assert_eq!(moved[0], None, "the edit spans from the start to the end");
        let edited = "select 1;\n\nselect 'ä';\nselect 3;";
        let moved = ranges(&statements, text, edited, Encoding::Utf16);
        assert_eq!(moved[0].unwrap().start, pos(0, 0));
        assert_eq!(moved[2].unwrap().start, pos(3, 0));
    }

    #[test]
    fn params_list_every_statement() {
        let mut run = RunTracker::new(2);
        run.started(0);
        let range = Range::default();
        let params = run.params("file:///q.sql", 4, &[Some(range)]);
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            serde_json::json!({
                "uri": "file:///q.sql",
                "run": 4,
                "statements": [
                    {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "state": "running"},
                    {"range": null, "state": "queued"},
                ]
            })
        );
    }
}

//! Errors crossing the FFI boundary. Messages never carry record contents.

use scissors_core::decisions::LogError;
use scissors_core::tasks::queue::QueueError;
use scissors_core::{RestoreError, SessionError};

/// What a store callback reports when the app's storage fails.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum StoreFailure {
    #[error("{message}")]
    Io { message: String },
}

/// A callback that throws something other than `StoreFailure` (a Python
/// exception, a Swift error of another type) is reported as a store failure
/// instead of aborting.
impl From<uniffi::UnexpectedUniFFICallbackError> for StoreFailure {
    fn from(e: uniffi::UnexpectedUniFFICallbackError) -> Self {
        StoreFailure::Io { message: e.reason }
    }
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    /// Storage failed before anything was recorded: the call changed
    /// nothing.
    #[error("storage failed: {message}")]
    Store { message: String },
    /// The call's change was made (a decision is durable in the log and
    /// applied, a task moved on), but the snapshot could not be written.
    /// The session in memory is current; `save` retries the write. If the
    /// app quits first, the next `open` replays the logged decisions from
    /// the last snapshot, and task progress since it is redone (tasks are
    /// idempotent). Do not repeat the call.
    #[error("done, but the session could not be saved: {message}")]
    NotSaved { message: String },
    #[error("the saved session is from a newer version of the app (format {found})")]
    TooNew { found: u32 },
    #[error("the saved session can't be read: {message}")]
    Corrupt { message: String },
    /// The snapshot reflects more log entries than the log holds.
    #[error("the saved session is ahead of the decision log ({applied} applied, {found} found)")]
    LogBehindSnapshot { applied: u64, found: u64 },
    /// There is no snapshot but the decision log holds entries: the
    /// snapshot was lost (deleted, or not restored with the log). Nothing
    /// was replayed and the log is untouched; the app must not open a fresh
    /// session over it (its decisions would land on the wrong people).
    #[error("the saved session is missing but the decision log holds {log_entries} entries")]
    SnapshotMissing { log_entries: u64 },
    #[error("the card refers to people no longer in the graph")]
    UnknownCard,
    #[error("no such task")]
    UnknownTask,
    #[error("the task can't make that move from its current state")]
    WrongTaskState,
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("can't undo: {reason}")]
    CannotUndo { reason: String },
    #[error("invalid decision: {reason}")]
    InvalidDecision { reason: String },
    #[error("entropy must be exactly 32 bytes")]
    BadEntropy,
    #[error("internal error: {message}")]
    Internal { message: String },
}

impl From<LogError> for FfiError {
    fn from(e: LogError) -> Self {
        match e {
            LogError::Store(s) => FfiError::Store {
                message: s.to_string(),
            },
            LogError::Corrupt { .. } => FfiError::Corrupt {
                message: e.to_string(),
            },
            LogError::DuplicateId(_) => FfiError::Internal {
                message: "a decision id was reused".into(),
            },
        }
    }
}

impl From<RestoreError> for FfiError {
    fn from(e: RestoreError) -> Self {
        match e {
            RestoreError::TooNew { found } => FfiError::TooNew { found },
            RestoreError::Corrupt(message) => FfiError::Corrupt { message },
            RestoreError::Log(l) => l.into(),
            RestoreError::LogBehindSnapshot { applied, found } => FfiError::LogBehindSnapshot {
                applied: applied as u64,
                found: found as u64,
            },
            RestoreError::SnapshotMissing { log_entries } => FfiError::SnapshotMissing {
                log_entries: log_entries as u64,
            },
        }
    }
}

impl From<SessionError> for FfiError {
    fn from(e: SessionError) -> Self {
        match e {
            SessionError::Log(l) => l.into(),
            SessionError::NothingToUndo => FfiError::NothingToUndo,
            SessionError::UnknownCard => FfiError::UnknownCard,
            SessionError::CannotUndoAfterRestart | SessionError::CannotUndoGraphChanged => {
                FfiError::CannotUndo {
                    reason: e.to_string(),
                }
            }
            SessionError::InvalidDecision(reason) => FfiError::InvalidDecision {
                reason: reason.to_string(),
            },
            SessionError::Graph(_) => FfiError::Internal {
                message: e.to_string(),
            },
        }
    }
}

impl From<QueueError> for FfiError {
    fn from(e: QueueError) -> Self {
        match e {
            QueueError::UnknownTask(_) => FfiError::UnknownTask,
            QueueError::NotClaimable(_) | QueueError::WrongState(_) => FfiError::WrongTaskState,
        }
    }
}

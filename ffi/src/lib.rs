//! The Social-Scissors core exposed to Swift (and to Python in tests)
//! through UniFFI. This layer never logs record contents.

use std::sync::{Arc, Mutex, MutexGuard};

use rand_chacha::rand_core::SeedableRng;
use rand_chacha::ChaCha20Rng;
use scissors_core::decisions::DecisionLog;
use scissors_core::guards::Guard;
use scissors_core::model::DeviceId;
use scissors_core::Session;

mod contacts;
mod errors;
mod stores;
mod views;

pub use contacts::{contact_version, AccountInput, ContactInput, ReadScopeView, SourceSummaryView};
pub use errors::{FfiError, StoreFailure};
use stores::CallbackLog;
pub use stores::{LogStoreCallback, SnapshotStoreCallback};
pub use views::{
    ActionInput, BreakView, CardKindView, CardView, ChannelView, DecideResult, FrequencyView,
    GuardAnimation, GuardView, LabelsView, PersonView,
};
pub use views::{
    ClaimView, PreconditionView, ProcessingPlanView, RecordVersionView, TaskErrorInput,
    TaskKindView, TaskView,
};

uniffi::setup_scaffolding!();

/// Length of the entropy the app passes for decision ids.
const ENTROPY_LEN: usize = 32;

#[derive(Debug, Clone, uniffi::Record)]
pub struct SessionConfig {
    pub device_id: String,
    pub default_country: String,
    /// Seeds batch composition on first launch; a restored session keeps its own.
    pub batch_seed: u64,
}

/// What `open` did with the log entries written after the last snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ReplayReportView {
    pub applied: u64,
    pub skipped: u64,
    /// The log's last entry was torn (a crash cut its append short) and was
    /// discarded through `LogStoreCallback::discard_last`. That decision was
    /// never acknowledged, so it is not in the session.
    pub torn_tail: bool,
}

struct State {
    session: Session<CallbackLog>,
    snapshots: Arc<dyn SnapshotStoreCallback>,
    /// The guard the last `decide` returned, for `mistake`.
    last_guard: Option<Guard>,
}

impl State {
    /// Writes the snapshot. Every mutating export calls this before it
    /// returns (ruling R10). The log entry of a decision is already durable,
    /// so a failure here loses nothing: the next launch replays it.
    fn persist(&self) -> Result<(), FfiError> {
        self.snapshots
            .write_atomic(self.session.to_snapshot_bytes())
            .map_err(|e| FfiError::Store {
                message: format!("snapshot write failed: {e}"),
            })
    }

    /// `persist` after the call already changed the session: a failure is
    /// `NotSaved`, not `Store`, so the app doesn't repeat the change.
    fn persist_change(&self) -> Result<(), FfiError> {
        self.persist().map_err(|e| match e {
            FfiError::Store { message } => FfiError::NotSaved { message },
            other => other,
        })
    }
}

/// One open session. Calls from any thread are serialized by an internal
/// lock; store callbacks run while it is held.
#[derive(uniffi::Object)]
pub struct ScissorsSession {
    inner: Mutex<State>,
    report: ReplayReportView,
}

impl ScissorsSession {
    /// The state, or `Internal` if an earlier call panicked part-way and may
    /// have left it inconsistent: the app should reopen the session.
    fn lock(&self) -> Result<MutexGuard<'_, State>, FfiError> {
        self.inner.lock().map_err(|_| FfiError::Internal {
            message: "an earlier call failed part-way; reopen the session".into(),
        })
    }
}

#[uniffi::export]
impl ScissorsSession {
    /// Restores the session: reads the snapshot, opens the decision log,
    /// replays entries written after the snapshot and recovers interrupted
    /// tasks (§11.4), then writes the snapshot so it reflects all of that.
    /// `entropy` is 32 bytes of OS randomness for decision ids.
    ///
    /// Single instance: open at most one session per log and snapshot
    /// store pair, and keep it for the app's lifetime. The lock inside a
    /// session serializes its own callers only; two sessions (or an app
    /// extension, widget or second process) over the same stores would
    /// each append and snapshot from their own state and lose or misplace
    /// decisions. Extensions must not open the app's stores.
    #[uniffi::constructor]
    pub fn open(
        config: SessionConfig,
        log: Arc<dyn LogStoreCallback>,
        snapshots: Arc<dyn SnapshotStoreCallback>,
        entropy: Vec<u8>,
    ) -> Result<Arc<Self>, FfiError> {
        let seed: [u8; ENTROPY_LEN] = entropy
            .as_slice()
            .try_into()
            .map_err(|_| FfiError::BadEntropy)?;
        let ids = Box::new(ChaCha20Rng::from_seed(seed));
        let bytes = snapshots.read().map_err(|e| FfiError::Store {
            message: format!("snapshot read failed: {e}"),
        })?;
        let log = DecisionLog::open(CallbackLog(log))?;
        let (session, report) = Session::restore(
            bytes.as_deref(),
            log,
            DeviceId(config.device_id),
            ids,
            config.default_country,
            config.batch_seed,
        )?;
        let state = State {
            session,
            snapshots,
            last_guard: None,
        };
        // Replay and restart recovery changed the state (ruling R12).
        state.persist()?;
        Ok(Arc::new(Self {
            inner: Mutex::new(state),
            report: ReplayReportView {
                applied: report.applied as u64,
                skipped: report.skipped as u64,
                torn_tail: report.torn_tail,
            },
        }))
    }

    /// What `open` replayed from the log.
    pub fn replay_report(&self) -> ReplayReportView {
        self.report
    }

    /// Writes the snapshot through `SnapshotStoreCallback::write_atomic`.
    pub fn save(&self) -> Result<(), FfiError> {
        self.lock()?.persist()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uniffi::{Lift, RustBuffer, RustCallStatus, RustCallStatusCode};

    /// Test-only export: exists only in test builds, never in the library.
    #[uniffi::export]
    fn panic_for_test() -> Result<(), FfiError> {
        panic!("boom from a test export");
    }

    /// Calls the generated FFI entry point the way Swift or Python would.
    /// UniFFI 0.33 catches the panic and reports it as an unexpected error
    /// carrying the panic message, not as an `FfiError` variant: Python
    /// raises `InternalError`, Swift throws `UniffiInternalError.rustPanic`.
    /// The process does not abort, which this test shows by continuing.
    #[test]
    fn panics_become_internal_errors() {
        let mut status = RustCallStatus::default();
        uniffi_scissors_ffi_fn_func_panic_for_test(&mut status);
        assert_eq!(status.code, RustCallStatusCode::UnexpectedError);
        let buf: RustBuffer = std::mem::ManuallyDrop::into_inner(status.error_buf);
        let message = <String as Lift<crate::UniFfiTag>>::try_lift(buf).unwrap();
        assert_eq!(message, "boom from a test export");
    }

    struct NoLog;
    impl LogStoreCallback for NoLog {
        fn append_durable(&self, _: Vec<u8>) -> Result<(), StoreFailure> {
            Ok(())
        }
        fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreFailure> {
            Ok(Vec::new())
        }
        fn discard_last(&self) -> Result<(), StoreFailure> {
            Ok(())
        }
    }

    struct NoSnapshots;
    impl SnapshotStoreCallback for NoSnapshots {
        fn read(&self) -> Result<Option<Vec<u8>>, StoreFailure> {
            Ok(None)
        }
        fn write_atomic(&self, _: Vec<u8>) -> Result<(), StoreFailure> {
            Ok(())
        }
    }

    /// After a call panicked while holding the lock, later calls get a
    /// typed `Internal` error instead of panicking in turn.
    #[test]
    fn a_poisoned_session_reports_internal() {
        let config = SessionConfig {
            device_id: "d".into(),
            default_country: "US".into(),
            batch_seed: 1,
        };
        let session =
            ScissorsSession::open(config, Arc::new(NoLog), Arc::new(NoSnapshots), vec![0; 32])
                .unwrap();
        session.save().unwrap();
        let s = session.clone();
        std::thread::spawn(move || {
            let _guard = s.inner.lock().unwrap();
            panic!("poison the lock");
        })
        .join()
        .unwrap_err();
        assert!(matches!(session.save(), Err(FfiError::Internal { .. })));
        // Reads report it too instead of an empty answer (final review item 9).
        assert!(matches!(session.tasks(), Err(FfiError::Internal { .. })));
        assert!(matches!(
            session.due_retries(0),
            Err(FfiError::Internal { .. })
        ));
        assert!(matches!(
            session.pending_count(),
            Err(FfiError::Internal { .. })
        ));
    }

    /// A log of entries this build doesn't understand: each is kept and
    /// skipped, which still counts as applied to the snapshot.
    struct FixedLog(Vec<Vec<u8>>);
    impl LogStoreCallback for FixedLog {
        fn append_durable(&self, _: Vec<u8>) -> Result<(), StoreFailure> {
            Ok(())
        }
        fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreFailure> {
            Ok(self.0.clone())
        }
        fn discard_last(&self) -> Result<(), StoreFailure> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingSnapshots(Mutex<Option<Vec<u8>>>);
    impl SnapshotStoreCallback for RecordingSnapshots {
        fn read(&self) -> Result<Option<Vec<u8>>, StoreFailure> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn write_atomic(&self, bytes: Vec<u8>) -> Result<(), StoreFailure> {
            *self.0.lock().unwrap() = Some(bytes);
            Ok(())
        }
    }

    fn applied_in(snapshots: &RecordingSnapshots) -> u64 {
        let bytes = snapshots.0.lock().unwrap().clone().expect("a snapshot");
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        v["applied_log_entries"].as_u64().unwrap()
    }

    /// Ruling R12: replay and restart recovery change state, so `open`
    /// writes the snapshot before it returns.
    #[test]
    fn open_writes_a_snapshot_that_catches_up_with_the_log() {
        let config = || SessionConfig {
            device_id: "d".into(),
            default_country: "US".into(),
            batch_seed: 1,
        };
        let snapshots = Arc::new(RecordingSnapshots::default());
        // A snapshot that reflects an empty log.
        ScissorsSession::open(
            config(),
            Arc::new(FixedLog(vec![])),
            snapshots.clone(),
            vec![0; 32],
        )
        .unwrap();
        assert_eq!(applied_in(&snapshots), 0);
        // The log is now one entry ahead of the snapshot.
        let log = FixedLog(vec![br#"{"v":99,"d":{}}"#.to_vec()]);
        let session =
            ScissorsSession::open(config(), Arc::new(log), snapshots.clone(), vec![0; 32]).unwrap();
        assert_eq!(session.replay_report().skipped, 1);
        assert_eq!(applied_in(&snapshots), 1);
    }
}

//! Session snapshot and restore: the whole session state as bytes the app
//! stores, so decisions, person ids, open cards and undo survive a relaunch.
//! The core does no I/O: the app writes the bytes and hands them back.

use std::collections::BTreeMap;

use rand::{RngCore, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};

use crate::decisions::{Action, DecisionId, DecisionLog, LogError, LogStore};
use crate::deck::batch::CalibrationHistory;
use crate::deck::cards::Card;
use crate::graph::Graph;
use crate::guards::GuardSession;
use crate::model::{DeviceId, RecordId};
use crate::session::{Session, UndoInfo};
use crate::tasks::queue::Queue;
use crate::time::Timestamp;

/// Format version of [`SessionSnapshot`]. Fields added later carry
/// `#[serde(default)]` and keep this version; a snapshot with a higher
/// version is refused rather than misread.
pub const SNAPSHOT_VERSION: u32 = 1;

/// Everything a session holds apart from the decision log itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub version: u32,
    /// Log entries (known + unknown) reflected in this state.
    pub applied_log_entries: usize,
    pub graph: Graph,
    pub queue: Queue,
    pub verifications: Vec<Card>,
    pub undo: BTreeMap<DecisionId, UndoInfo>,
    pub guards: GuardSession,
    pub history: CalibrationHistory,
    pub generation: u64,
    pub batch_seed: u64,
    /// Absent in snapshots written before it existed: none.
    #[serde(default)]
    pub removed_decisions: BTreeMap<RecordId, (Action, Timestamp)>,
}

#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    #[error("the saved session is from a newer version of the app (format {found})")]
    TooNew { found: u32 },
    #[error("the saved session can't be read: {0}")]
    Corrupt(String),
    #[error(transparent)]
    Log(#[from] LogError),
    /// The snapshot reflects more log entries than the log holds: the log
    /// lost entries the snapshot depends on.
    #[error(
        "the saved session is ahead of the decision log ({applied} entries applied, {found} found)"
    )]
    LogBehindSnapshot { applied: usize, found: usize },
    /// There is no snapshot but the log holds entries: the snapshot was
    /// lost. Its decisions refer to people by node ids that only the
    /// snapshot can place (a fresh graph hands the same ids to other
    /// people), so nothing is replayed and the log is left as it is.
    #[error("the saved session is missing but the decision log holds {log_entries} entries")]
    SnapshotMissing { log_entries: usize },
}

/// What a restore did with the log entries written after the snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplayReport {
    pub applied: usize,
    pub skipped: usize,
    /// The log's last entry was torn (an append cut short by a crash) and
    /// was discarded: that decision was never acknowledged, so it is not in
    /// the session.
    pub torn_tail: bool,
}

/// Just the version, read before the rest so a newer layout is refused
/// rather than reported as corrupt.
#[derive(Deserialize)]
struct VersionProbe {
    version: u32,
}

impl<S: LogStore> Session<S> {
    /// Log entries (known and unknown) this session's state reflects.
    pub fn applied_log_entries(&self) -> usize {
        self.log.len()
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            version: SNAPSHOT_VERSION,
            applied_log_entries: self.log.len(),
            graph: self.graph.clone(),
            queue: self.queue.clone(),
            verifications: self.verifications.clone(),
            undo: self.undo.clone(),
            guards: self.guards.clone(),
            history: self.history.clone(),
            generation: self.generation,
            batch_seed: self.batch_seed,
            removed_decisions: self.removed_decisions.clone(),
        }
    }

    /// The snapshot as JSON bytes for the app to store.
    pub fn to_snapshot_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&self.snapshot())
            .expect("a snapshot holds only maps with string keys, so it always encodes")
    }

    /// Rebuilds a session on launch. `None` is a first launch: an empty graph,
    /// seeded with `batch_seed`; with a non-empty log it is refused with
    /// [`RestoreError::SnapshotMissing`]. A stored snapshot uses its own
    /// batch seed.
    ///
    /// Log entries written after the snapshot (index `>= applied_log_entries`)
    /// are replayed, each exactly once: the log is written before the
    /// snapshot, so a crash between the two leaves decisions only in the log.
    /// The report says how many were applied and how many skipped (unknown
    /// entries, or cards that no longer resolve). The batch generator is then
    /// re-seeded with the number of log entries the state reflects, so the
    /// batch order after a relaunch is deterministic. Tasks left running or
    /// claimed are recovered last, so the caller gets a session on which
    /// recovery has already run before anything else (§11.4).
    ///
    /// A snapshot that reflects more entries than the log holds is refused
    /// with [`RestoreError::LogBehindSnapshot`].
    pub fn restore(
        bytes: Option<&[u8]>,
        log: DecisionLog<S>,
        device: DeviceId,
        ids: Box<dyn RngCore + Send>,
        default_country: String,
        batch_seed: u64,
    ) -> Result<(Self, ReplayReport), RestoreError> {
        let Some(bytes) = bytes else {
            if !log.is_empty() {
                return Err(RestoreError::SnapshotMissing {
                    log_entries: log.len(),
                });
            }
            let mut s = Session::new(
                Graph::default(),
                log,
                device,
                batch_seed,
                ids,
                default_country,
            );
            let report = ReplayReport {
                torn_tail: s.log.torn_tail(),
                ..ReplayReport::default()
            };
            s.queue.recover_after_restart();
            return Ok((s, report));
        };
        let probe: VersionProbe =
            serde_json::from_slice(bytes).map_err(|e| RestoreError::Corrupt(e.to_string()))?;
        if probe.version > SNAPSHOT_VERSION {
            return Err(RestoreError::TooNew {
                found: probe.version,
            });
        }
        if probe.version == 0 {
            return Err(RestoreError::Corrupt("snapshot version 0".into()));
        }
        let snap: SessionSnapshot =
            serde_json::from_slice(bytes).map_err(|e| RestoreError::Corrupt(e.to_string()))?;
        if snap.applied_log_entries > log.len() {
            return Err(RestoreError::LogBehindSnapshot {
                applied: snap.applied_log_entries,
                found: log.len(),
            });
        }
        let mut s = Session::new(
            snap.graph,
            log,
            device,
            snap.batch_seed,
            ids,
            default_country,
        );
        s.queue = snap.queue;
        s.verifications = snap.verifications;
        s.undo = snap.undo;
        s.guards = snap.guards;
        s.history = snap.history;
        s.generation = snap.generation;
        s.removed_decisions = snap.removed_decisions;
        let mut report = s.replay_from(snap.applied_log_entries);
        report.torn_tail = s.log.torn_tail();
        s.rng = ChaCha8Rng::seed_from_u64(snap.batch_seed ^ s.applied_log_entries() as u64);
        s.queue.recover_after_restart();
        Ok((s, report))
    }
}

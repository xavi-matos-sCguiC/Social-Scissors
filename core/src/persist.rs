//! Session snapshot and restore: the whole session state as bytes the app
//! stores, so decisions, person ids, open cards and undo survive a relaunch.
//! The core does no I/O: the app writes the bytes and hands them back.

use std::collections::BTreeMap;

use rand::{RngCore, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};

use crate::decisions::{DecisionId, DecisionLog, LogError, LogStore};
use crate::deck::batch::CalibrationHistory;
use crate::deck::cards::Card;
use crate::graph::Graph;
use crate::guards::GuardSession;
use crate::model::DeviceId;
use crate::session::{Session, UndoInfo};
use crate::tasks::queue::Queue;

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
}

#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    #[error("the saved session is from a newer version of the app (format {found})")]
    TooNew { found: u32 },
    #[error("the saved session can't be read: {0}")]
    Corrupt(String),
    #[error(transparent)]
    Log(#[from] LogError),
}

/// Just the version, read before the rest so a newer layout is refused
/// rather than reported as corrupt.
#[derive(Deserialize)]
struct VersionProbe {
    version: u32,
}

impl<S: LogStore> Session<S> {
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
        }
    }

    /// The snapshot as JSON bytes for the app to store.
    pub fn to_snapshot_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&self.snapshot())
            .expect("a snapshot holds only maps with string keys, so it always encodes")
    }

    /// Rebuilds a session on launch. `None` is a first launch: an empty graph,
    /// seeded with `batch_seed`. A stored snapshot uses its own batch seed,
    /// re-seeded with the number of log entries it reflects, so the batch
    /// order after a relaunch is deterministic. Tasks left running or claimed
    /// are recovered before anything else (§11.4).
    ///
    /// Log entries past `applied_log_entries` are not replayed here.
    pub fn restore(
        bytes: Option<&[u8]>,
        log: DecisionLog<S>,
        device: DeviceId,
        ids: Box<dyn RngCore + Send>,
        default_country: String,
        batch_seed: u64,
    ) -> Result<Self, RestoreError> {
        let Some(bytes) = bytes else {
            let mut s = Session::new(
                Graph::default(),
                log,
                device,
                batch_seed,
                ids,
                default_country,
            );
            s.queue.recover_after_restart();
            return Ok(s);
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
        let mut s = Session::new(
            snap.graph,
            log,
            device,
            snap.batch_seed,
            ids,
            default_country,
        );
        s.rng = ChaCha8Rng::seed_from_u64(snap.batch_seed ^ snap.applied_log_entries as u64);
        s.queue = snap.queue;
        s.verifications = snap.verifications;
        s.undo = snap.undo;
        s.guards = snap.guards;
        s.history = snap.history;
        s.generation = snap.generation;
        s.queue.recover_after_restart();
        Ok(s)
    }
}

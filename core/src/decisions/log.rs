use super::types::{Decision, DecisionId};
use crate::deck::cards::CardRef;
use std::collections::BTreeSet;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("store write failed: {0}")]
    Write(String),
    #[error("store read failed: {0}")]
    Read(String),
}

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("decision log entry {index} is corrupt")]
    Corrupt { index: usize },
    #[error("decision {0:?} is already in the log")]
    DuplicateId(DecisionId),
}

pub trait LogStore {
    fn append_durable(&mut self, bytes: &[u8]) -> Result<(), StoreError>;
    fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreError>;
}

#[derive(Debug, Default, Clone)]
pub struct MemoryLogStore {
    pub entries: Vec<Vec<u8>>,
    pub fail_next: bool,
}

impl LogStore for MemoryLogStore {
    fn append_durable(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        if self.fail_next {
            self.fail_next = false;
            return Err(StoreError::Write("simulated write failure".into()));
        }
        self.entries.push(bytes.to_vec());
        Ok(())
    }
    fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreError> {
        Ok(self.entries.clone())
    }
}

/// Version of the on-disk entry envelope: `{"v":1,"d":<Decision>}`.
pub const LOG_FORMAT: u32 = 1;

/// One stored log entry. Entries this build cannot understand (a newer
/// format version, or an action it does not know) are kept verbatim and
/// skipped, never fatal (§11.3).
#[derive(Debug, Clone, PartialEq)]
pub enum LogEntry {
    Known(Decision),
    Unknown { index: usize, raw: Vec<u8> },
}

#[derive(serde::Deserialize)]
struct RawEnvelope {
    v: u32,
    d: serde_json::Value,
}

fn decode(index: usize, bytes: &[u8]) -> Result<LogEntry, LogError> {
    let env: RawEnvelope =
        serde_json::from_slice(bytes).map_err(|_| LogError::Corrupt { index })?;
    if env.v == LOG_FORMAT {
        if let Ok(d) = serde_json::from_value::<Decision>(env.d) {
            return Ok(LogEntry::Known(d));
        }
    }
    Ok(LogEntry::Unknown {
        index,
        raw: bytes.to_vec(),
    })
}

pub struct DecisionLog<S: LogStore> {
    store: S,
    entries: Vec<LogEntry>,
    ids: BTreeSet<DecisionId>,
}

impl<S: LogStore> DecisionLog<S> {
    pub fn open(store: S) -> Result<Self, LogError> {
        let mut entries = Vec::new();
        for (index, bytes) in store.read_all()?.iter().enumerate() {
            entries.push(decode(index, bytes)?);
        }
        let ids = entries
            .iter()
            .filter_map(|e| match e {
                LogEntry::Known(d) => Some(d.id.clone()),
                LogEntry::Unknown { .. } => None,
            })
            .collect();
        Ok(Self {
            store,
            entries,
            ids,
        })
    }

    /// Durably stores the decision first; memory changes only after success.
    /// An id already among the known entries is rejected without touching
    /// the store.
    pub fn append(&mut self, d: Decision) -> Result<(), LogError> {
        if self.ids.contains(&d.id) {
            return Err(LogError::DuplicateId(d.id));
        }
        let bytes = serde_json::to_vec(&serde_json::json!({"v": LOG_FORMAT, "d": &d}))
            .map_err(|e| StoreError::Write(format!("could not encode decision: {e}")))?;
        self.store.append_durable(&bytes)?;
        self.ids.insert(d.id.clone());
        self.entries.push(LogEntry::Known(d));
        Ok(())
    }

    /// Every entry, known and unknown; the index is the position in the store.
    pub fn entries(&self) -> &[LogEntry] {
        &self.entries
    }
    /// Total entries in the log, including unknown ones.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn unknown_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e, LogEntry::Unknown { .. }))
            .count()
    }
    /// The decisions this build understands, in log order.
    pub fn decisions(&self) -> Vec<&Decision> {
        self.known().collect()
    }
    fn known(&self) -> impl DoubleEndedIterator<Item = &Decision> {
        self.entries.iter().filter_map(|e| match e {
            LogEntry::Known(d) => Some(d),
            LogEntry::Unknown { .. } => None,
        })
    }
    /// Latest decision for the card that has not been undone. Undo decisions
    /// themselves are never returned; unknown entries are skipped.
    pub fn latest_for(&self, c: &CardRef) -> Option<&Decision> {
        self.known().rev().find(|d| {
            d.card == *c
                && d.undoes.is_none()
                && !self.known().any(|u| u.undoes.as_ref() == Some(&d.id))
        })
    }
    pub fn into_store(self) -> S {
        self.store
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decisions::types::{Action, DecisionId};
    use crate::model::{DeviceId, NodeId};
    use crate::time::Timestamp;
    use rand::SeedableRng;

    fn nid(s: &str) -> NodeId {
        NodeId(s.into())
    }
    fn keep() -> Action {
        Action::Keep { confirmed: false }
    }
    fn cut() -> Action {
        Action::Cut {
            confirmed: false,
            report: false,
            already_removed_on: None,
        }
    }
    fn dec_on(id: &str, node: &str, action: Action) -> Decision {
        Decision {
            id: DecisionId(id.into()),
            card: CardRef::Node(nid(node)),
            action,
            at: Timestamp(0),
            device: DeviceId("dev".into()),
            undoes: None,
        }
    }
    fn dec(id: &str, action: Action) -> Decision {
        dec_on(id, "n1", action)
    }
    fn undo_of(id: &str, target: &str) -> Decision {
        Decision {
            undoes: Some(DecisionId(target.into())),
            ..dec(id, Action::Later)
        }
    }

    #[test]
    fn append_then_reopen_replays() {
        let mut log = DecisionLog::open(MemoryLogStore::default()).unwrap();
        log.append(dec("d1", keep())).unwrap();
        let store = log.into_store();
        let log2 = DecisionLog::open(store).unwrap();
        assert_eq!(log2.decisions().len(), 1);
    }

    #[test]
    fn failed_store_write_is_not_acknowledged() {
        let s = MemoryLogStore {
            fail_next: true,
            ..Default::default()
        };
        let mut log = DecisionLog::open(s).unwrap();
        assert!(log.append(dec("d1", keep())).is_err());
        assert!(log.decisions().is_empty());
        // fail_next resets: the next append succeeds.
        log.append(dec("d2", keep())).unwrap();
        assert_eq!(log.decisions().len(), 1);
    }

    #[test]
    fn corrupt_entry_is_reported_not_skipped() {
        let s = MemoryLogStore {
            entries: vec![b"{not json".to_vec()],
            fail_next: false,
        };
        assert!(matches!(
            DecisionLog::open(s),
            Err(LogError::Corrupt { index: 0 })
        ));
    }

    #[test]
    fn latest_for_ignores_undone() {
        let mut log = DecisionLog::open(MemoryLogStore::default()).unwrap();
        log.append(dec_on("d1", "n1", cut())).unwrap();
        log.append(undo_of("d2", "d1")).unwrap();
        assert!(log.latest_for(&CardRef::Node(nid("n1"))).is_none());
    }

    #[test]
    fn undoing_a_redecision_restores_the_earlier_one() {
        let mut log = DecisionLog::open(MemoryLogStore::default()).unwrap();
        log.append(dec("d1", keep())).unwrap();
        log.append(dec("d2", cut())).unwrap();
        log.append(undo_of("d3", "d2")).unwrap();
        let latest = log.latest_for(&CardRef::Node(nid("n1"))).unwrap();
        assert_eq!(latest.id, DecisionId("d1".into()));
        assert_eq!(latest.action, keep());
    }

    #[test]
    fn new_id_is_32_lowercase_hex() {
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(7);
        let a = DecisionId::new_id(&mut rng);
        let b = DecisionId::new_id(&mut rng);
        assert_eq!(a.0.len(), 32);
        assert!(a.0.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_ne!(a, b);
    }

    #[test]
    fn duplicate_id_is_rejected_and_not_stored() {
        let mut log = DecisionLog::open(MemoryLogStore::default()).unwrap();
        log.append(dec("d1", keep())).unwrap();
        assert!(matches!(
            log.append(dec("d1", cut())),
            Err(LogError::DuplicateId(id)) if id == DecisionId("d1".into())
        ));
        assert_eq!(log.decisions().len(), 1);
        assert_eq!(log.into_store().entries.len(), 1);
    }

    const UNKNOWN_ACTION: &[u8] = br#"{"v":1,"d":{"id":"ff","card":{"Node":"n0000000001"},"action":{"Teleport":{}},"at":5,"device":"d","undoes":null}}"#;

    fn enc(d: &Decision) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"v": 1, "d": d})).unwrap()
    }

    #[test]
    fn entries_are_written_with_a_version_envelope() {
        let mut log = DecisionLog::open(MemoryLogStore::default()).unwrap();
        log.append(dec("d1", keep())).unwrap();
        let store = log.into_store();
        let v: serde_json::Value = serde_json::from_slice(&store.entries[0]).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["d"]["id"], "d1");
    }

    #[test]
    fn unknown_action_is_kept_and_skipped() {
        let s = MemoryLogStore {
            entries: vec![
                enc(&dec_on("d1", "n1", keep())),
                UNKNOWN_ACTION.to_vec(),
                enc(&dec_on("d2", "n2", cut())),
            ],
            fail_next: false,
        };
        let log = DecisionLog::open(s).unwrap();
        assert_eq!(log.decisions().len(), 2);
        assert_eq!(log.unknown_count(), 1);
        assert_eq!(log.len(), 3);
        match &log.entries()[1] {
            LogEntry::Unknown { index, raw } => {
                assert_eq!(*index, 1);
                assert_eq!(raw.as_slice(), UNKNOWN_ACTION);
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn newer_format_version_is_kept_and_skipped() {
        let raw = br#"{"v":2,"d":{"anything":true}}"#.to_vec();
        let s = MemoryLogStore {
            entries: vec![raw.clone()],
            fail_next: false,
        };
        let log = DecisionLog::open(s).unwrap();
        assert_eq!(log.unknown_count(), 1);
        assert!(log.decisions().is_empty());
        assert!(matches!(&log.entries()[0], LogEntry::Unknown { raw: r, .. } if *r == raw));
    }

    #[test]
    fn bytes_that_are_not_json_are_still_corrupt() {
        let s = MemoryLogStore {
            entries: vec![enc(&dec("d1", keep())), b"\xff\x00".to_vec()],
            fail_next: false,
        };
        assert!(matches!(
            DecisionLog::open(s),
            Err(LogError::Corrupt { index: 1 })
        ));
    }

    #[test]
    fn latest_for_ignores_unknown_entries() {
        let s = MemoryLogStore {
            entries: vec![enc(&dec_on("d1", "n1", keep())), UNKNOWN_ACTION.to_vec()],
            fail_next: false,
        };
        let log = DecisionLog::open(s).unwrap();
        let latest = log.latest_for(&CardRef::Node(nid("n1"))).unwrap();
        assert_eq!(latest.id, DecisionId("d1".into()));
    }

    #[test]
    fn append_after_unknown_entries_keeps_indices() {
        let s = MemoryLogStore {
            entries: vec![UNKNOWN_ACTION.to_vec()],
            fail_next: false,
        };
        let mut log = DecisionLog::open(s).unwrap();
        log.append(dec("d1", keep())).unwrap();
        assert_eq!(log.len(), 2);
        assert!(matches!(
            log.entries()[0],
            LogEntry::Unknown { index: 0, .. }
        ));
        assert!(matches!(log.entries()[1], LogEntry::Known(_)));
    }
}

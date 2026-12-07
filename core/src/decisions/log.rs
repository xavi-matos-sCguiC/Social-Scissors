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

pub struct DecisionLog<S: LogStore> {
    store: S,
    decisions: Vec<Decision>,
    ids: BTreeSet<DecisionId>,
}

impl<S: LogStore> DecisionLog<S> {
    pub fn open(store: S) -> Result<Self, LogError> {
        let mut decisions = Vec::new();
        for (index, bytes) in store.read_all()?.iter().enumerate() {
            let d: Decision =
                serde_json::from_slice(bytes).map_err(|_| LogError::Corrupt { index })?;
            decisions.push(d);
        }
        let ids = decisions.iter().map(|d| d.id.clone()).collect();
        Ok(Self {
            store,
            decisions,
            ids,
        })
    }

    /// Durably stores the decision first; memory changes only after success.
    /// An id already in the log is rejected without touching the store.
    pub fn append(&mut self, d: Decision) -> Result<(), LogError> {
        if self.ids.contains(&d.id) {
            return Err(LogError::DuplicateId(d.id));
        }
        let bytes = serde_json::to_vec(&d)
            .map_err(|e| StoreError::Write(format!("could not encode decision: {e}")))?;
        self.store.append_durable(&bytes)?;
        self.ids.insert(d.id.clone());
        self.decisions.push(d);
        Ok(())
    }
    pub fn decisions(&self) -> &[Decision] {
        &self.decisions
    }
    /// Latest decision for the card that has not been undone. Undo decisions
    /// themselves are never returned.
    pub fn latest_for(&self, c: &CardRef) -> Option<&Decision> {
        self.decisions.iter().rev().find(|d| {
            d.card == *c
                && d.undoes.is_none()
                && !self
                    .decisions
                    .iter()
                    .any(|u| u.undoes.as_ref() == Some(&d.id))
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
}

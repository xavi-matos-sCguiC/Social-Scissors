use crate::deck::cards::CardRef;
use crate::model::{AccountRef, Answer, DeviceId, Network, RecordId};
use crate::time::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DecisionId(pub String);

impl DecisionId {
    /// 16 random bytes as 32 lowercase hex characters.
    pub fn new_id(rng: &mut impl rand::RngCore) -> DecisionId {
        let mut b = [0u8; 16];
        rng.fill_bytes(&mut b);
        DecisionId(b.iter().map(|x| format!("{x:02x}")).collect())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MergeResolution {
    PlatformLink,
    SoftLink,
    /// Any records not in `chosen` are soft-linked.
    Combine {
        chosen: Vec<RecordId>,
        keep_in: AccountRef,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Action {
    Keep {
        confirmed: bool,
    },
    Cut {
        confirmed: bool,
        report: bool,
        already_removed_on: Option<Network>,
    },
    Later,
    Check,
    SamePerson(MergeResolution),
    DifferentPeople,
    Restore,
    LetGo,
    KeepOneVersion(RecordId),
    KeepBoth,
    Separate,
    Answer(Answer),
    /// Mass disappearance only: replace the card with one card per record.
    ReviewIndividually,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub id: DecisionId,
    pub card: CardRef,
    pub action: Action,
    pub at: Timestamp,
    pub device: DeviceId,
    pub undoes: Option<DecisionId>,
}

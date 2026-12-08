use crate::decisions::DecisionId;
use crate::links::Link;
use crate::model::{AccountRef, DeviceId, Network, NodeId, RecordId};
use crate::time::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TaskId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskMode {
    Background,
    NeedsUser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkOutAction {
    Unfriend,
    Unfollow,
    RemoveConnection,
    RemoveFriend,
    LeaveServer,
    LeaveCommunity,
    BlockOrReport,
    Report,
    Refollow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TaskKind {
    Backup {
        records: Vec<RecordId>,
    },
    /// `combine_copy` is true when this removes a duplicate after a combine
    /// (worded "Delete copy from {account}"), false for a plain cut.
    DeleteContact {
        record: RecordId,
        combine_copy: bool,
        /// The record's version when the decision was made. The app
        /// compares it with the contact's current version (the FFI's
        /// `contact_version`) right before deleting (§11.1); a re-read that
        /// finds another version stops the task.
        #[serde(default)]
        version: u64,
    },
    RestoreContact {
        record: RecordId,
    },
    CombineContacts {
        into: AccountRef,
        records: Vec<RecordId>,
        /// Each record's version when the decision was made (see
        /// `DeleteContact::version`).
        #[serde(default)]
        versions: Vec<(RecordId, u64)>,
    },
    PlatformLink {
        records: Vec<RecordId>,
    },
    /// `leftover` is empty for a plain soft-link resolution; after a partial
    /// combine it lists the records that were left out of the combine (and
    /// `records` is those plus the kept record).
    SoftLink {
        records: Vec<RecordId>,
        leftover: Vec<RecordId>,
    },
    DeleteTelegramContact {
        record: RecordId,
    },
    ApiReport {
        record: RecordId,
        network: Network,
    },
    LinkOut {
        record: RecordId,
        network: Network,
        action: LinkOutAction,
        link: Option<Link>,
    },
    /// A contact in a read-only account, which the user must remove themselves.
    ManualContactRemoval {
        record: RecordId,
        account: AccountRef,
    },
    VerifyRemoval {
        record: RecordId,
        network: Network,
    },
    MarkKept {
        node: NodeId,
    },
    MarkSeparate {
        nodes: Vec<NodeId>,
    },
    SaveAnswer {
        node: NodeId,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WaitReason {
    Connection,
    Sync,
    Permission,
    SignIn(Network),
    Device(String),
    User,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TaskState {
    Pending,
    Claimed {
        device: DeviceId,
    },
    Running {
        attempt: u8,
    },
    Done,
    Waiting(WaitReason),
    RetryAt {
        attempt: u8,
        at: Timestamp,
    },
    CouldntFinish {
        reason: String,
    },
    Cancelled,
    Opened,
    Skipped,
    SentUnconfirmed,
    /// The decision was undone while this task ran and its outcome is unknown:
    /// the next claim re-reads the record and either queues the restore or
    /// cancels. It never runs again.
    RecheckAfterUndo,
    /// The record changed since the decision (§11.1): the task stopped
    /// without running and never runs. The re-ask card is plan 2b (R19).
    StoppedForVerification,
}

impl TaskState {
    /// True once nothing more will happen to the task on its own.
    pub fn is_settled(&self) -> bool {
        matches!(
            self,
            TaskState::Done
                | TaskState::Cancelled
                | TaskState::Skipped
                | TaskState::SentUnconfirmed
                | TaskState::CouldntFinish { .. }
                | TaskState::StoppedForVerification
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TaskError {
    Offline,
    Transient,
    RateLimited { retry_after_secs: i64 },
    AuthExpired(Network),
    Forbidden(Network),
    NotFound,
    UnknownOutcome,
    ChangedSinceDecision,
    PermissionDenied,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub decision: DecisionId,
    pub kind: TaskKind,
    pub mode: TaskMode,
    pub state: TaskState,
}

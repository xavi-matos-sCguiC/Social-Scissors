//! The deck over FFI: card views, decide, guards, breaks and undo. Every
//! string the app shows comes from the core (`card_title`, `labels`,
//! `source_label`, `guard_copy`, `break_copy`, the signal reason texts);
//! nothing here words user copy. Nothing here logs record contents.

use scissors_core::config::RETRY_JITTER;
use scissors_core::decisions::{Action, LogStore, MergeResolution};
use scissors_core::deck::batch::CardPool;
use scissors_core::deck::cards::{
    card_ref, card_title, network_from_key, network_key, Card, CardKind, CardRef, VerificationKind,
};
use scissors_core::deck::labels::{source_label, DirectionLabels};
use scissors_core::graph::Graph;
use scissors_core::guards::{break_copy, guard_copy, BreakKind, Guard};
use scissors_core::links::LinkConfidence;
use scissors_core::model::{
    AccountRef, Answer, Channel, FrequencyAnswer, NodeId, Record, RecordId, Source,
};
use scissors_core::signals::bots::{assess_bot, bot_reason_text};
use scissors_core::signals::duplicates::evidence_text;
use scissors_core::signals::freshness::{familiar_reason_text, freshness, Freshness};
use scissors_core::tasks::queue::{
    ClaimOutcome, Hold, Precondition, PreconditionCheck, ProcessingPlan,
};
use scissors_core::tasks::{
    task_label, Task, TaskError, TaskId, TaskKind, TaskMode, TaskState, WaitReason,
};
use scissors_core::time::Timestamp;
use scissors_core::{DecideOutcome, Session};

use crate::{FfiError, ScissorsSession};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CardKindView {
    Verification,
    Merge,
    Bot,
    Unclear,
    Stale,
    Fresh,
}

/// One record on a card.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PersonView {
    pub record_id: String,
    pub display_name: Option<String>,
    pub handle: Option<String>,
    /// "Contacts · iCloud" for a contact, the network's name otherwise.
    pub source_label: String,
    /// The contacts account id; `None` for a network record.
    pub account_id: Option<String>,
    pub read_only: bool,
    pub phones: Vec<String>,
    pub emails: Vec<String>,
    pub default_avatar: bool,
}

/// The text on each swipe direction, and the optional fifth button.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LabelsView {
    pub right: String,
    pub left: String,
    pub up: String,
    pub down: String,
    pub down_sub: String,
    /// "Review one by one" on a mass-disappearance card; `None` elsewhere.
    pub review_one_by_one: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CardView {
    /// Opaque; pass it back to `decide`.
    pub handle: String,
    pub kind: CardKindView,
    pub title: String,
    pub people: Vec<PersonView>,
    /// Why the card is here (merge evidence, bot reasons, familiarity).
    pub evidence: Vec<String>,
    /// Put off earlier with Later or Check: "Back from earlier".
    pub returning: bool,
    pub labels: LabelsView,
    /// Ask how often they're in touch before a Keep or Cut.
    pub needs_answer: bool,
    /// "disappeared" | "reappeared" | "conflicting-edit" | "mass-disappearance".
    pub verification: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FrequencyView {
    ThisWeek,
    ThisMonth,
    FewTimesAYear,
    Rarely,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ChannelView {
    Calls,
    Texts,
    WhatsApp,
    Telegram,
    Email,
    InPerson,
    SocialDms,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ActionInput {
    Keep {
        confirmed: bool,
    },
    /// `already_removed_on` is a stable network key ("instagram", "x", ...).
    Cut {
        confirmed: bool,
        report: bool,
        already_removed_on: Option<String>,
    },
    Later,
    Check,
    SameAsSoftLink,
    SameAsPlatformLink,
    /// `chosen` are record ids; `keep_in_account` is the contacts account id
    /// of one of the records on the card.
    Combine {
        chosen: Vec<String>,
        keep_in_account: String,
    },
    DifferentPeople,
    Restore,
    LetGo,
    KeepOneVersion {
        record_id: String,
    },
    KeepBoth,
    Separate,
    ReviewIndividually,
    Answer {
        frequency: FrequencyView,
        channels: Vec<ChannelView>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GuardAnimation {
    /// Cutting someone familiar.
    Shake,
    /// Keeping a suspected bot.
    GrowShrink,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GuardView {
    pub title: String,
    pub body: String,
    pub confirm: String,
    pub mistake: String,
    pub animation: GuardAnimation,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DecideResult {
    Recorded { tasks: u32 },
    NeedsConfirmation { guard_view: GuardView },
    NeedsAnswerFirst,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BreakView {
    pub title: String,
    pub body: String,
    pub playful: bool,
}

impl From<DirectionLabels> for LabelsView {
    fn from(l: DirectionLabels) -> Self {
        Self {
            right: l.right,
            left: l.left,
            up: l.up,
            down: l.down,
            down_sub: l.down_sub,
            review_one_by_one: l.review_one_by_one,
        }
    }
}

impl From<FrequencyView> for FrequencyAnswer {
    fn from(f: FrequencyView) -> Self {
        match f {
            FrequencyView::ThisWeek => FrequencyAnswer::ThisWeek,
            FrequencyView::ThisMonth => FrequencyAnswer::ThisMonth,
            FrequencyView::FewTimesAYear => FrequencyAnswer::FewTimesAYear,
            FrequencyView::Rarely => FrequencyAnswer::Rarely,
            FrequencyView::Never => FrequencyAnswer::Never,
        }
    }
}

impl From<ChannelView> for Channel {
    fn from(c: ChannelView) -> Self {
        match c {
            ChannelView::Calls => Channel::Calls,
            ChannelView::Texts => Channel::Texts,
            ChannelView::WhatsApp => Channel::WhatsApp,
            ChannelView::Telegram => Channel::Telegram,
            ChannelView::Email => Channel::Email,
            ChannelView::InPerson => Channel::InPerson,
            ChannelView::SocialDms => Channel::SocialDms,
        }
    }
}

impl From<&CardKind> for CardKindView {
    fn from(k: &CardKind) -> Self {
        match k {
            CardKind::Verification => CardKindView::Verification,
            CardKind::Merge => CardKindView::Merge,
            CardKind::Bot => CardKindView::Bot,
            CardKind::Unclear => CardKindView::Unclear,
            CardKind::Stale => CardKindView::Stale,
            CardKind::Fresh => CardKindView::Fresh,
        }
    }
}

pub(crate) fn person_view(r: &Record) -> PersonView {
    let (account_id, read_only) = match &r.source {
        Source::Contacts(a) => (Some(a.id.clone()), a.read_only),
        Source::Network(_) => (None, false),
    };
    PersonView {
        record_id: r.id.0.clone(),
        display_name: r.display_name.clone(),
        handle: r.handle.clone(),
        source_label: source_label(&r.source),
        account_id,
        read_only,
        phones: r.phones.clone(),
        emails: r.emails.clone(),
        default_avatar: r.default_avatar,
    }
}

pub(crate) fn handle_of(c: &Card) -> String {
    serde_json::to_string(&card_ref(c)).expect("a card ref always serializes")
}

/// A string that is not a handle names no card.
pub(crate) fn parse_handle(h: &str) -> Result<CardRef, FfiError> {
    serde_json::from_str(h).map_err(|_| FfiError::UnknownCard)
}

/// The open card a handle names, from the current pool. A person with an
/// open verification card is decided on only there (the deck shows them on
/// no other card), so their node card does not resolve.
pub(crate) fn open_card(pool: &CardPool, wanted: &CardRef) -> Option<Card> {
    let card = pool.cards.iter().find(|c| card_ref(c) == *wanted)?;
    if let Card::Node { node, .. } = card {
        let held = pool.held_records.get(node).map_or(&[][..], Vec::as_slice);
        let verifying = pool.cards.iter().any(|c| match c {
            Card::Verification { records, .. } => records.iter().any(|r| held.contains(r)),
            _ => false,
        });
        if verifying {
            return None;
        }
    }
    Some(card.clone())
}

fn invalid(reason: &str) -> FfiError {
    FfiError::InvalidDecision {
        reason: reason.into(),
    }
}

fn card_nodes(c: &Card, g: &Graph) -> Vec<NodeId> {
    match c {
        Card::Node { node, .. } => vec![node.clone()],
        Card::Merge(m) => m.nodes.clone(),
        Card::Verification { records, .. } => records
            .iter()
            .filter_map(|r| g.node_of(r).cloned())
            .collect(),
    }
}

/// The records a card shows, in card order, each once.
fn card_records<'g>(c: &Card, g: &'g Graph) -> Vec<&'g Record> {
    let mut out: Vec<&Record> = match c {
        Card::Verification { records, .. } => records.iter().filter_map(|r| g.record(r)).collect(),
        _ => card_nodes(c, g)
            .iter()
            .flat_map(|n| g.records_of(n))
            .collect(),
    };
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|r| seen.insert(r.id.clone()));
    out
}

/// The contacts account, among the card's records, with this id.
fn account_on_card(c: &Card, g: &Graph, id: &str) -> Option<AccountRef> {
    card_records(c, g)
        .into_iter()
        .find_map(|r| match &r.source {
            Source::Contacts(a) if a.id == id => Some(a.clone()),
            _ => None,
        })
}

/// The core action for an input. Whether the action fits the card is the
/// core's call (`decide` validates); this only translates.
pub(crate) fn to_action(
    input: ActionInput,
    card: &Card,
    g: &Graph,
    now: Timestamp,
) -> Result<Action, FfiError> {
    Ok(match input {
        ActionInput::Keep { confirmed } => Action::Keep { confirmed },
        ActionInput::Cut {
            confirmed,
            report,
            already_removed_on,
        } => Action::Cut {
            confirmed,
            report,
            already_removed_on: already_removed_on
                .map(|k| network_from_key(&k).ok_or_else(|| invalid("unknown network")))
                .transpose()?,
        },
        ActionInput::Later => Action::Later,
        ActionInput::Check => Action::Check,
        ActionInput::SameAsSoftLink => Action::SamePerson(MergeResolution::SoftLink),
        ActionInput::SameAsPlatformLink => Action::SamePerson(MergeResolution::PlatformLink),
        ActionInput::Combine {
            chosen,
            keep_in_account,
        } => Action::SamePerson(MergeResolution::Combine {
            chosen: chosen.into_iter().map(RecordId).collect(),
            keep_in: account_on_card(card, g, &keep_in_account)
                .ok_or_else(|| invalid("the account to keep them in is not on this card"))?,
        }),
        ActionInput::DifferentPeople => Action::DifferentPeople,
        ActionInput::Restore => Action::Restore,
        ActionInput::LetGo => Action::LetGo,
        ActionInput::KeepOneVersion { record_id } => Action::KeepOneVersion(RecordId(record_id)),
        ActionInput::KeepBoth => Action::KeepBoth,
        ActionInput::Separate => Action::Separate,
        ActionInput::ReviewIndividually => Action::ReviewIndividually,
        ActionInput::Answer {
            frequency,
            channels,
        } => Action::Answer(Answer {
            frequency: frequency.into(),
            channels: channels.into_iter().map(Channel::from).collect(),
            at: now,
        }),
    })
}

pub(crate) fn guard_view(g: &Guard) -> GuardView {
    let copy = guard_copy(g);
    GuardView {
        title: copy.title,
        body: copy.body,
        confirm: copy.confirm,
        mistake: copy.mistake,
        animation: match g {
            Guard::CutFamiliar { .. } => GuardAnimation::Shake,
            Guard::KeepBot { .. } => GuardAnimation::GrowShrink,
        },
    }
}

pub(crate) fn break_view(k: BreakKind) -> BreakView {
    let playful = k == BreakKind::Playful;
    let (title, body) = break_copy(k);
    BreakView {
        title,
        body,
        playful,
    }
}

fn verification_key(k: &VerificationKind) -> &'static str {
    match k {
        VerificationKind::Disappeared { .. } => "disappeared",
        VerificationKind::Reappeared => "reappeared",
        VerificationKind::ConflictingEdit => "conflicting-edit",
        VerificationKind::MassDisappearance { .. } => "mass-disappearance",
    }
}

/// Why the card is here, in the core's words; empty when the core has none.
fn evidence(c: &Card, g: &Graph, now: Timestamp) -> Vec<String> {
    match c {
        Card::Merge(m) => vec![evidence_text(m)],
        Card::Node {
            node,
            kind: CardKind::Bot,
        } => g
            .node(node)
            .and_then(|n| {
                n.records.iter().find_map(|r| {
                    let a = assess_bot(g, r, now);
                    a.suspected.then(|| bot_reason_text(&a, g))
                })
            })
            .into_iter()
            .collect(),
        Card::Node {
            node,
            kind: CardKind::Fresh,
        } => match freshness(g, node, now) {
            Freshness::Fresh(reason) => vec![familiar_reason_text(&reason)],
            _ => vec![],
        },
        _ => vec![],
    }
}

pub(crate) fn card_view<S: LogStore>(s: &Session<S>, c: &Card, now: Timestamp) -> CardView {
    let g = s.graph();
    let (kind, verification) = match c {
        Card::Node { kind, .. } => (kind.into(), None),
        Card::Merge(_) => (CardKindView::Merge, None),
        Card::Verification { kind, .. } => (
            CardKindView::Verification,
            Some(verification_key(kind).to_string()),
        ),
    };
    CardView {
        handle: handle_of(c),
        kind,
        title: card_title(c, g),
        people: card_records(c, g).into_iter().map(person_view).collect(),
        evidence: evidence(c, g, now),
        returning: s.is_returning(c),
        labels: s.labels(c).into(),
        needs_answer: s.needs_answer(c, now),
        verification,
    }
}

#[uniffi::export]
impl ScissorsSession {
    /// The next batch of up to 10 cards. `now` is Unix seconds. Writes the
    /// snapshot (the batch moves calibration history) before returning.
    pub fn next_batch(&self, now: i64) -> Result<Vec<CardView>, FfiError> {
        let now = Timestamp(now);
        let mut st = self.lock()?;
        let batch = st.session.next_batch(now);
        let views = batch
            .cards
            .iter()
            .map(|c| card_view(&st.session, c, now))
            .collect();
        st.persist_change()?;
        Ok(views)
    }

    /// Decides on the card `handle` names, if it is still open; a card that
    /// left the pool (decided, or its person gone or under verification)
    /// is `UnknownCard`. The decision is durable in the log before this
    /// returns `Recorded`; a guard or a missing answer writes nothing.
    /// Writes the snapshot before returning (R10); if that fails after the
    /// decision was recorded the error is `NotSaved` (the decision stands).
    pub fn decide(
        &self,
        handle: String,
        action: ActionInput,
        now: i64,
    ) -> Result<DecideResult, FfiError> {
        let wanted = parse_handle(&handle)?;
        let now = Timestamp(now);
        let mut st = self.lock()?;
        let card = open_card(&st.session.pool(now), &wanted).ok_or(FfiError::UnknownCard)?;
        let action = to_action(action, &card, st.session.graph(), now)?;
        let outcome = st.session.decide(&card, action, now)?;
        st.last_guard = None;
        let result = match outcome {
            DecideOutcome::Recorded { tasks } => DecideResult::Recorded {
                tasks: u32::try_from(tasks).unwrap_or(u32::MAX),
            },
            DecideOutcome::NeedsConfirmation(g) => {
                let guard_view = guard_view(&g);
                st.last_guard = Some(g);
                DecideResult::NeedsConfirmation { guard_view }
            }
            DecideOutcome::NeedsAnswerFirst => DecideResult::NeedsAnswerFirst,
        };
        if matches!(result, DecideResult::Recorded { .. }) {
            st.persist_change()?;
        } else {
            // Nothing was recorded.
            st.persist()?;
        }
        Ok(result)
    }

    /// The user tapped "my mistake" on the guard the last `decide` returned.
    /// The second such tap suggests a break. `None` when no guard is
    /// waiting. Writes the snapshot before returning (R10).
    pub fn mistake(&self) -> Result<Option<BreakView>, FfiError> {
        let mut st = self.lock()?;
        let brk = match st.last_guard.take() {
            Some(g) => st.session.mistake(&g),
            None => None,
        };
        st.persist_change()?;
        Ok(brk.map(break_view))
    }

    /// The user dismissed the break suggestion; the mistake count restarts.
    /// Writes the snapshot before returning (R10).
    pub fn keep_going(&self) -> Result<(), FfiError> {
        let mut st = self.lock()?;
        st.session.keep_going();
        st.persist_change()
    }

    /// Undoes the most recent decision. Writes the snapshot before returning (R10).
    pub fn undo_last(&self, now: i64) -> Result<(), FfiError> {
        let mut st = self.lock()?;
        st.session.undo_last(Timestamp(now))?;
        st.last_guard = None;
        st.persist_change()
    }
}

/// A task's kind, flattened for the app. Kinds with no step of their own for
/// the app (marking, saving answers, Telegram contact removal) are `Other`;
/// the label says what they are.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum TaskKindView {
    Backup {
        record_ids: Vec<String>,
    },
    /// `version` is the contact's version when the decision was made: right
    /// before deleting, re-read the contact and compare `contact_version`
    /// of it; a different value means it changed since the decision, so
    /// claim with `PreconditionView::Changed` (§11.1).
    DeleteContact {
        record_id: String,
        combine_copy: bool,
        version: u64,
    },
    RestoreContact {
        record_id: String,
    },
    /// `versions`: each contact's version when the decision was made (see
    /// `DeleteContact`).
    CombineContacts {
        into_account: String,
        record_ids: Vec<String>,
        versions: Vec<RecordVersionView>,
    },
    PlatformLink {
        record_ids: Vec<String>,
    },
    SoftLink {
        record_ids: Vec<String>,
    },
    ApiReport {
        record_id: String,
        network: String,
    },
    /// `confidence` is "stable_id", "handle" or "find_manually" (also when
    /// there is no url).
    LinkOut {
        record_id: String,
        network: String,
        url: Option<String>,
        confidence: String,
    },
    ManualContactRemoval {
        record_id: String,
        account: String,
    },
    VerifyRemoval {
        record_id: String,
    },
    Other {
        label: String,
    },
}

/// A record and its version when a decision was made.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RecordVersionView {
    pub record_id: String,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaskView {
    pub id: String,
    pub kind: TaskKindView,
    /// The core's wording, e.g. "Delete from Contacts".
    pub label: String,
    pub needs_user: bool,
    /// Stable lowercase name: "pending", "claimed", "running", "done",
    /// "waiting", "retry_at", "couldnt_finish", "cancelled", "opened",
    /// "skipped", "sent_unconfirmed", "recheck_after_undo",
    /// "stopped_for_verification" (the record changed since the decision;
    /// it never runs).
    pub state: String,
    /// Why a task couldn't finish (plain wording); in state
    /// "stopped_for_verification" the stable key "changed_since_decision".
    /// `None` in every other state.
    pub detail: Option<String>,
    /// What the task waits for, as a stable lowercase key. In state
    /// "waiting": "connection", "sync", "permission", "sign_in", "device" or
    /// "user". A pending delete or combine held until the steps that protect
    /// the contacts succeed: "waiting_for_backup", "waiting_for_combine", or
    /// "backup_failed" / "combine_failed" when that step ended without
    /// succeeding, "missing_backup" when no backup of its decision lists its
    /// contacts, "missing_combine" for a combine's copy delete with no
    /// combine (in these four it never runs). `None` otherwise.
    pub wait_reason: Option<String>,
}

/// 1:1 with the core `TaskError`; networks are `network_key` strings.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum TaskErrorInput {
    Offline,
    Transient,
    RateLimited { retry_after_secs: i64 },
    AuthExpired { network: String },
    Forbidden { network: String },
    NotFound,
    UnknownOutcome,
    ChangedSinceDecision,
    PermissionDenied,
}

/// What the app found when it re-read the record right before claiming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PreconditionView {
    Ok,
    AlreadyGone,
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ClaimView {
    Run,
    AlreadyDone,
    StoppedForVerification,
    Undone,
    /// A delete or combine held until its backup (and, for a combine's copy
    /// deletes, the combine) succeeded; nothing changed. The task's
    /// `wait_reason` says which. It is offered in a later plan once they have.
    WaitingForBackup,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ProcessingPlanView {
    /// Tasks that may run in parallel.
    pub background: Vec<String>,
    /// Tasks that need the user, one at a time, oldest first.
    pub user_steps: Vec<String>,
    /// Tasks of undone decisions to claim for a re-check (they never run).
    pub recheck: Vec<String>,
}

impl From<PreconditionView> for Precondition {
    fn from(p: PreconditionView) -> Self {
        match p {
            PreconditionView::Ok => Precondition::Ok,
            PreconditionView::AlreadyGone => Precondition::AlreadyGone,
            PreconditionView::Changed => Precondition::Changed,
        }
    }
}

impl From<ClaimOutcome> for ClaimView {
    fn from(c: ClaimOutcome) -> Self {
        match c {
            ClaimOutcome::Run => ClaimView::Run,
            ClaimOutcome::AlreadyDone => ClaimView::AlreadyDone,
            ClaimOutcome::StoppedForVerification => ClaimView::StoppedForVerification,
            ClaimOutcome::Undone => ClaimView::Undone,
            ClaimOutcome::WaitingForBackup => ClaimView::WaitingForBackup,
        }
    }
}

fn task_ids(ids: Vec<TaskId>) -> Vec<String> {
    ids.into_iter().map(|t| t.0).collect()
}

impl From<ProcessingPlan> for ProcessingPlanView {
    fn from(p: ProcessingPlan) -> Self {
        ProcessingPlanView {
            background: task_ids(p.background),
            user_steps: task_ids(p.user_serial),
            recheck: task_ids(p.recheck),
        }
    }
}

impl TryFrom<TaskErrorInput> for TaskError {
    type Error = FfiError;
    fn try_from(e: TaskErrorInput) -> Result<Self, FfiError> {
        let net = |k: &str| network_from_key(k).ok_or_else(|| invalid("unknown network"));
        Ok(match e {
            TaskErrorInput::Offline => TaskError::Offline,
            TaskErrorInput::Transient => TaskError::Transient,
            TaskErrorInput::RateLimited { retry_after_secs } => {
                TaskError::RateLimited { retry_after_secs }
            }
            TaskErrorInput::AuthExpired { network } => TaskError::AuthExpired(net(&network)?),
            TaskErrorInput::Forbidden { network } => TaskError::Forbidden(net(&network)?),
            TaskErrorInput::NotFound => TaskError::NotFound,
            TaskErrorInput::UnknownOutcome => TaskError::UnknownOutcome,
            TaskErrorInput::ChangedSinceDecision => TaskError::ChangedSinceDecision,
            TaskErrorInput::PermissionDenied => TaskError::PermissionDenied,
        })
    }
}

/// The app switches on these strings: never rename them.
pub(crate) fn state_name(s: &TaskState) -> &'static str {
    match s {
        TaskState::Pending => "pending",
        TaskState::Claimed { .. } => "claimed",
        TaskState::Running { .. } => "running",
        TaskState::Done => "done",
        TaskState::Waiting(_) => "waiting",
        TaskState::RetryAt { .. } => "retry_at",
        TaskState::CouldntFinish { .. } => "couldnt_finish",
        TaskState::Cancelled => "cancelled",
        TaskState::Opened => "opened",
        TaskState::Skipped => "skipped",
        TaskState::SentUnconfirmed => "sent_unconfirmed",
        TaskState::RecheckAfterUndo => "recheck_after_undo",
        TaskState::StoppedForVerification => "stopped_for_verification",
    }
}

/// The app switches on these strings: never rename them.
pub(crate) fn wait_reason_name(r: &WaitReason) -> &'static str {
    match r {
        WaitReason::Connection => "connection",
        WaitReason::Sync => "sync",
        WaitReason::Permission => "permission",
        WaitReason::SignIn(_) => "sign_in",
        WaitReason::Device(_) => "device",
        WaitReason::User => "user",
    }
}

/// The app switches on these strings: never rename them.
pub(crate) fn hold_name(h: Hold) -> &'static str {
    match h {
        Hold::WaitingForBackup => "waiting_for_backup",
        Hold::BackupFailed => "backup_failed",
        Hold::WaitingForCombine => "waiting_for_combine",
        Hold::CombineFailed => "combine_failed",
        Hold::MissingBackup => "missing_backup",
        Hold::MissingCombine => "missing_combine",
    }
}

pub(crate) fn confidence_name(c: LinkConfidence) -> &'static str {
    match c {
        LinkConfidence::StableId => "stable_id",
        LinkConfidence::Handle => "handle",
        LinkConfidence::FindManually => "find_manually",
    }
}

fn ids_of(records: &[RecordId]) -> Vec<String> {
    records.iter().map(|r| r.0.clone()).collect()
}

pub(crate) fn task_kind_view(t: &Task, g: &Graph) -> TaskKindView {
    match &t.kind {
        TaskKind::Backup { records } => TaskKindView::Backup {
            record_ids: ids_of(records),
        },
        TaskKind::DeleteContact {
            record,
            combine_copy,
            version,
        } => TaskKindView::DeleteContact {
            record_id: record.0.clone(),
            combine_copy: *combine_copy,
            version: *version,
        },
        TaskKind::RestoreContact { record } => TaskKindView::RestoreContact {
            record_id: record.0.clone(),
        },
        TaskKind::CombineContacts {
            into,
            records,
            versions,
        } => TaskKindView::CombineContacts {
            into_account: into.id.clone(),
            record_ids: ids_of(records),
            versions: versions
                .iter()
                .map(|(r, v)| RecordVersionView {
                    record_id: r.0.clone(),
                    version: *v,
                })
                .collect(),
        },
        TaskKind::PlatformLink { records } => TaskKindView::PlatformLink {
            record_ids: ids_of(records),
        },
        TaskKind::SoftLink { records, .. } => TaskKindView::SoftLink {
            record_ids: ids_of(records),
        },
        TaskKind::ApiReport { record, network } => TaskKindView::ApiReport {
            record_id: record.0.clone(),
            network: network_key(*network).into(),
        },
        TaskKind::LinkOut {
            record,
            network,
            link,
            ..
        } => TaskKindView::LinkOut {
            record_id: record.0.clone(),
            network: network_key(*network).into(),
            url: link.as_ref().map(|l| l.url.clone()),
            confidence: confidence_name(
                link.as_ref()
                    .map_or(LinkConfidence::FindManually, |l| l.confidence),
            )
            .into(),
        },
        TaskKind::ManualContactRemoval { record, account } => TaskKindView::ManualContactRemoval {
            record_id: record.0.clone(),
            account: account.id.clone(),
        },
        TaskKind::VerifyRemoval { record, .. } => TaskKindView::VerifyRemoval {
            record_id: record.0.clone(),
        },
        TaskKind::DeleteTelegramContact { .. }
        | TaskKind::MarkKept { .. }
        | TaskKind::MarkSeparate { .. }
        | TaskKind::SaveAnswer { .. } => TaskKindView::Other {
            label: task_label(t, g),
        },
    }
}

/// `TaskView::detail` of a task stopped because its record changed since
/// the decision. The app switches on it: never rename it.
pub(crate) const CHANGED_SINCE_DECISION: &str = "changed_since_decision";

/// `hold` is the queue's `Queue::hold` for the task.
pub(crate) fn task_view(t: &Task, g: &Graph, hold: Option<Hold>) -> TaskView {
    TaskView {
        id: t.id.0.clone(),
        kind: task_kind_view(t, g),
        label: task_label(t, g),
        needs_user: t.mode == TaskMode::NeedsUser,
        state: state_name(&t.state).into(),
        detail: match &t.state {
            TaskState::CouldntFinish { reason } => Some(reason.clone()),
            TaskState::StoppedForVerification => Some(CHANGED_SINCE_DECISION.into()),
            _ => None,
        },
        wait_reason: match &t.state {
            TaskState::Waiting(r) => Some(wait_reason_name(r).into()),
            _ => hold.map(|h| hold_name(h).into()),
        },
    }
}

/// The app's re-read of the record, as the core's precondition check.
struct AppCheck(Precondition);

impl PreconditionCheck for AppCheck {
    fn check(&self, _: &Task) -> Precondition {
        self.0
    }
}

/// The core takes retry jitter as an argument and owns no entropy. The FFI
/// has none to spare for this, so it spreads retries deterministically by
/// task id: the same task always backs off the same way, different tasks
/// differ, all within `RETRY_JITTER`.
fn jitter_for(id: &TaskId) -> f64 {
    let h =
        id.0.bytes()
            .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    RETRY_JITTER * f64::from(h % 1000) / 1000.0
}

#[uniffi::export]
impl ScissorsSession {
    /// Every task, oldest first.
    pub fn tasks(&self) -> Result<Vec<TaskView>, FfiError> {
        let mut st = self.lock()?;
        let st = &mut *st;
        let queue = st.session.queue();
        let tasks: Vec<Task> = queue.tasks().to_vec();
        let holds: Vec<Option<Hold>> = tasks.iter().map(|t| queue.hold(t)).collect();
        Ok(tasks
            .iter()
            .zip(holds)
            .map(|(t, hold)| task_view(t, st.session.graph(), hold))
            .collect())
    }

    /// Tells the queue the app is about to run tasks and returns what may
    /// start. Writes the snapshot before returning (R10).
    pub fn start_processing(&self) -> Result<ProcessingPlanView, FfiError> {
        let mut st = self.lock()?;
        let device = st.session.device().clone();
        let plan = st.session.queue().start_processing(&device);
        st.persist_change()?;
        Ok(plan.into())
    }

    /// Claims a task after the app re-read its record: `precondition` is
    /// what it found. `Run` means go ahead and report back with
    /// `task_succeeded` or `task_failed`. Writes the snapshot before
    /// returning (R10).
    pub fn claim(
        &self,
        task_id: String,
        precondition: PreconditionView,
    ) -> Result<ClaimView, FfiError> {
        let mut st = self.lock()?;
        let device = st.session.device().clone();
        let check = AppCheck(precondition.into());
        let outcome = st
            .session
            .queue()
            .claim_and_check(&TaskId(task_id), &device, &check)?;
        st.persist_change()?;
        Ok(outcome.into())
    }

    /// The claimed task finished. Writes the snapshot before returning (R10).
    pub fn task_succeeded(&self, task_id: String) -> Result<(), FfiError> {
        let mut st = self.lock()?;
        st.session.queue().on_success(&TaskId(task_id))?;
        st.persist_change()
    }

    /// The claimed task failed; `now` is Unix seconds and times the retry.
    /// Writes the snapshot before returning (R10).
    pub fn task_failed(
        &self,
        task_id: String,
        error: TaskErrorInput,
        now: i64,
    ) -> Result<(), FfiError> {
        let error = TaskError::try_from(error)?;
        let id = TaskId(task_id);
        let mut st = self.lock()?;
        st.session
            .queue()
            .on_error(&id, error, Timestamp(now), jitter_for(&id))?;
        st.persist_change()
    }

    /// The user was sent out to a network or to Contacts. Writes the
    /// snapshot before returning (R10).
    pub fn mark_opened(&self, task_id: String) -> Result<(), FfiError> {
        let mut st = self.lock()?;
        st.session.queue().mark_opened(&TaskId(task_id))?;
        st.persist_change()
    }

    /// The user says they did the step. Writes the snapshot before returning (R10).
    pub fn mark_done(&self, task_id: String) -> Result<(), FfiError> {
        let mut st = self.lock()?;
        st.session.queue().mark_done(&TaskId(task_id))?;
        st.persist_change()
    }

    /// The user skipped the step. Writes the snapshot before returning (R10).
    pub fn mark_skipped(&self, task_id: String) -> Result<(), FfiError> {
        let mut st = self.lock()?;
        st.session.queue().mark_skipped(&TaskId(task_id))?;
        st.persist_change()
    }

    /// Tasks whose retry time has come; claim each to run it again.
    pub fn due_retries(&self, now: i64) -> Result<Vec<String>, FfiError> {
        let mut st = self.lock()?;
        Ok(task_ids(st.session.queue().due_retries(Timestamp(now))))
    }

    /// Tasks not yet settled.
    pub fn pending_count(&self) -> Result<u32, FfiError> {
        let mut st = self.lock()?;
        Ok(u32::try_from(st.session.queue().pending_count()).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scissors_core::model::Network;
    use scissors_core::signals::duplicates::MergeSuggestion;

    fn now() -> Timestamp {
        Timestamp(1_800_000_000)
    }

    fn account(id: &str, read_only: bool) -> AccountRef {
        AccountRef {
            id: id.into(),
            display: format!("Account {id}"),
            read_only,
            also_in: String::new(),
        }
    }

    fn record(id: &str, source: Source) -> Record {
        Record {
            id: RecordId(id.into()),
            source,
            native_id: id.into(),
            handle: None,
            display_name: Some("Rosa Diaz".into()),
            phones: vec!["+1 555 0100".into()],
            emails: vec![],
            photo_hash: None,
            default_avatar: false,
            is_group: false,
            account_created: None,
            following: None,
            followers: None,
            mutuals: 0,
            last_interaction: None,
            last_post: None,
            connected_since: None,
            edited_at: None,
            version: 1,
        }
    }

    /// Two contacts of one person in two accounts, and a merge card over them.
    fn merge_fixture() -> (Graph, Card) {
        let mut g = Graph::default();
        let a = g.insert_record(record(
            "contacts:a",
            Source::Contacts(account("icloud", false)),
        ));
        let b = g.insert_record(record(
            "contacts:b",
            Source::Contacts(account("google", false)),
        ));
        let mut nodes = vec![a, b];
        nodes.sort();
        let card = Card::Merge(MergeSuggestion {
            nodes,
            evidence: vec![],
            phone_nodes: 2,
            email_nodes: 0,
            photo_nodes: 0,
        });
        (g, card)
    }

    fn every_card() -> Vec<Card> {
        let node = |k: CardKind| Card::Node {
            node: NodeId(format!("n-{k:?}")),
            kind: k,
        };
        let ver = |kind: VerificationKind| Card::Verification {
            kind,
            records: vec![RecordId("contacts:b".into()), RecordId("contacts:a".into())],
            at: now(),
        };
        let (_, merge) = merge_fixture();
        vec![
            node(CardKind::Bot),
            node(CardKind::Unclear),
            node(CardKind::Stale),
            node(CardKind::Fresh),
            merge,
            ver(VerificationKind::Disappeared {
                decided_keep_at: None,
            }),
            ver(VerificationKind::Reappeared),
            ver(VerificationKind::ConflictingEdit),
            ver(VerificationKind::MassDisappearance {
                source: Source::Network(Network::X),
                count: 2,
            }),
        ]
    }

    #[test]
    fn handle_round_trips_for_every_card_kind() {
        let cards = every_card();
        let pool = CardPool {
            cards: cards.clone(),
            held_records: Default::default(),
        };
        for c in &cards {
            let h = handle_of(c);
            assert_eq!(parse_handle(&h).unwrap(), card_ref(c), "{h}");
            assert_eq!(open_card(&pool, &card_ref(c)).as_ref(), Some(c), "{h}");
        }
        assert!(matches!(
            parse_handle("not a handle"),
            Err(FfiError::UnknownCard)
        ));
    }

    /// Handles are opaque to the app but must stay the same across launches
    /// for a card shown before a restart.
    #[test]
    fn node_handle_is_the_card_ref_json() {
        let c = Card::Node {
            node: NodeId("n1".into()),
            kind: CardKind::Stale,
        };
        assert_eq!(handle_of(&c), r#"{"Node":"n1"}"#);
    }

    #[test]
    fn a_person_under_verification_is_decided_only_there() {
        let (g, _) = merge_fixture();
        let a = g.node_of(&RecordId("contacts:a".into())).unwrap().clone();
        let node = Card::Node {
            node: a.clone(),
            kind: CardKind::Unclear,
        };
        let ver = Card::Verification {
            kind: VerificationKind::Disappeared {
                decided_keep_at: None,
            },
            records: vec![RecordId("contacts:a".into())],
            at: now(),
        };
        let pool = CardPool {
            cards: vec![node.clone(), ver.clone()],
            held_records: [(a, vec![RecordId("contacts:a".into())])].into(),
        };
        assert_eq!(open_card(&pool, &card_ref(&node)), None);
        assert_eq!(open_card(&pool, &card_ref(&ver)), Some(ver));
    }

    #[test]
    fn action_input_maps_to_core_action() {
        let (g, card) = merge_fixture();
        let rid = |s: &str| RecordId(s.into());
        let table: Vec<(ActionInput, Action)> = vec![
            (
                ActionInput::Keep { confirmed: false },
                Action::Keep { confirmed: false },
            ),
            (
                ActionInput::Keep { confirmed: true },
                Action::Keep { confirmed: true },
            ),
            (
                ActionInput::Cut {
                    confirmed: true,
                    report: true,
                    already_removed_on: Some("instagram".into()),
                },
                Action::Cut {
                    confirmed: true,
                    report: true,
                    already_removed_on: Some(Network::Instagram),
                },
            ),
            (
                ActionInput::Cut {
                    confirmed: false,
                    report: false,
                    already_removed_on: None,
                },
                Action::Cut {
                    confirmed: false,
                    report: false,
                    already_removed_on: None,
                },
            ),
            (ActionInput::Later, Action::Later),
            (ActionInput::Check, Action::Check),
            (
                ActionInput::SameAsSoftLink,
                Action::SamePerson(MergeResolution::SoftLink),
            ),
            (
                ActionInput::SameAsPlatformLink,
                Action::SamePerson(MergeResolution::PlatformLink),
            ),
            (
                ActionInput::Combine {
                    chosen: vec!["contacts:a".into(), "contacts:b".into()],
                    keep_in_account: "google".into(),
                },
                Action::SamePerson(MergeResolution::Combine {
                    chosen: vec![rid("contacts:a"), rid("contacts:b")],
                    keep_in: account("google", false),
                }),
            ),
            (ActionInput::DifferentPeople, Action::DifferentPeople),
            (ActionInput::Restore, Action::Restore),
            (ActionInput::LetGo, Action::LetGo),
            (
                ActionInput::KeepOneVersion {
                    record_id: "contacts:a".into(),
                },
                Action::KeepOneVersion(rid("contacts:a")),
            ),
            (ActionInput::KeepBoth, Action::KeepBoth),
            (ActionInput::Separate, Action::Separate),
            (ActionInput::ReviewIndividually, Action::ReviewIndividually),
            (
                ActionInput::Answer {
                    frequency: FrequencyView::FewTimesAYear,
                    channels: vec![
                        ChannelView::Calls,
                        ChannelView::Texts,
                        ChannelView::WhatsApp,
                        ChannelView::Telegram,
                        ChannelView::Email,
                        ChannelView::InPerson,
                        ChannelView::SocialDms,
                    ],
                },
                Action::Answer(Answer {
                    frequency: FrequencyAnswer::FewTimesAYear,
                    channels: vec![
                        Channel::Calls,
                        Channel::Texts,
                        Channel::WhatsApp,
                        Channel::Telegram,
                        Channel::Email,
                        Channel::InPerson,
                        Channel::SocialDms,
                    ],
                    at: now(),
                }),
            ),
        ];
        for (input, want) in table {
            let got = to_action(input.clone(), &card, &g, now()).unwrap();
            assert_eq!(got, want, "{input:?}");
        }
        for (f, want) in [
            (FrequencyView::ThisWeek, FrequencyAnswer::ThisWeek),
            (FrequencyView::ThisMonth, FrequencyAnswer::ThisMonth),
            (FrequencyView::FewTimesAYear, FrequencyAnswer::FewTimesAYear),
            (FrequencyView::Rarely, FrequencyAnswer::Rarely),
            (FrequencyView::Never, FrequencyAnswer::Never),
        ] {
            let input = ActionInput::Answer {
                frequency: f,
                channels: vec![],
            };
            match to_action(input, &card, &g, now()).unwrap() {
                Action::Answer(a) => assert_eq!(a.frequency, want),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn bad_action_inputs_are_invalid_decisions() {
        let (g, card) = merge_fixture();
        let bad = [
            ActionInput::Cut {
                confirmed: true,
                report: false,
                already_removed_on: Some("myspace".into()),
            },
            // A display name is not a key.
            ActionInput::Cut {
                confirmed: true,
                report: false,
                already_removed_on: Some("Instagram".into()),
            },
            ActionInput::Combine {
                chosen: vec!["contacts:a".into(), "contacts:b".into()],
                keep_in_account: "exchange".into(),
            },
        ];
        for input in bad {
            assert!(
                matches!(
                    to_action(input.clone(), &card, &g, now()),
                    Err(FfiError::InvalidDecision { .. })
                ),
                "{input:?}"
            );
        }
    }

    #[test]
    fn guards_carry_core_copy_and_their_animation() {
        let familiar = Guard::CutFamiliar {
            title: "Ana Ruiz".into(),
            reason: "You said you contact them this week".into(),
        };
        let v = guard_view(&familiar);
        let copy = guard_copy(&familiar);
        assert_eq!(
            (v.title, v.body, v.confirm, v.mistake),
            (copy.title, copy.body, copy.confirm, copy.mistake)
        );
        assert_eq!(v.animation, GuardAnimation::Shake);
        let bot = Guard::KeepBot {
            title: "@bot".into(),
            reason: "Made 3 days ago.".into(),
        };
        assert_eq!(guard_view(&bot).animation, GuardAnimation::GrowShrink);
        assert_eq!(guard_view(&bot).title, guard_copy(&bot).title);
    }

    #[test]
    fn breaks_carry_core_copy() {
        for (k, playful) in [(BreakKind::Calm, false), (BreakKind::Playful, true)] {
            let (title, body) = break_copy(k.clone());
            assert_eq!(
                break_view(k),
                BreakView {
                    title,
                    body,
                    playful
                }
            );
        }
    }

    #[test]
    fn labels_carry_every_field() {
        let l = DirectionLabels {
            left: "L".into(),
            right: "R".into(),
            up: "U".into(),
            down: "D".into(),
            down_sub: "S".into(),
            review_one_by_one: Some("O".into()),
        };
        assert_eq!(
            LabelsView::from(l),
            LabelsView {
                right: "R".into(),
                left: "L".into(),
                up: "U".into(),
                down: "D".into(),
                down_sub: "S".into(),
                review_one_by_one: Some("O".into()),
            }
        );
    }

    #[test]
    fn people_carry_their_source() {
        let mut r = record("contacts:a", Source::Contacts(account("icloud", true)));
        r.emails = vec!["rosa@example.org".into()];
        let p = person_view(&r);
        assert_eq!(p.record_id, "contacts:a");
        assert_eq!(p.source_label, source_label(&r.source));
        assert_eq!(p.account_id.as_deref(), Some("icloud"));
        assert!(p.read_only);
        assert_eq!(p.emails, r.emails);
        let mut n = record("x:1", Source::Network(Network::X));
        n.handle = Some("rosa".into());
        n.default_avatar = true;
        let p = person_view(&n);
        assert_eq!(p.source_label, "X");
        assert_eq!(p.account_id, None);
        assert!(!p.read_only);
        assert!(p.default_avatar);
        assert_eq!(p.handle.as_deref(), Some("rosa"));
    }

    #[test]
    fn task_error_mapping_is_total() {
        let masto = Network::Mastodon;
        let table = [
            (TaskErrorInput::Offline, TaskError::Offline),
            (TaskErrorInput::Transient, TaskError::Transient),
            (
                TaskErrorInput::RateLimited {
                    retry_after_secs: 90,
                },
                TaskError::RateLimited {
                    retry_after_secs: 90,
                },
            ),
            (
                TaskErrorInput::AuthExpired {
                    network: "mastodon".into(),
                },
                TaskError::AuthExpired(masto),
            ),
            (
                TaskErrorInput::Forbidden {
                    network: "mastodon".into(),
                },
                TaskError::Forbidden(masto),
            ),
            (TaskErrorInput::NotFound, TaskError::NotFound),
            (TaskErrorInput::UnknownOutcome, TaskError::UnknownOutcome),
            (
                TaskErrorInput::ChangedSinceDecision,
                TaskError::ChangedSinceDecision,
            ),
            (
                TaskErrorInput::PermissionDenied,
                TaskError::PermissionDenied,
            ),
        ];
        for (input, expected) in table {
            assert_eq!(TaskError::try_from(input.clone()).unwrap(), expected);
        }
        for bad in [
            TaskErrorInput::AuthExpired {
                network: "myspace".into(),
            },
            TaskErrorInput::Forbidden { network: "".into() },
        ] {
            assert!(matches!(
                TaskError::try_from(bad),
                Err(FfiError::InvalidDecision { .. })
            ));
        }
    }

    #[test]
    fn precondition_and_claim_mapping_is_total() {
        let pre = [
            (PreconditionView::Ok, Precondition::Ok),
            (PreconditionView::AlreadyGone, Precondition::AlreadyGone),
            (PreconditionView::Changed, Precondition::Changed),
        ];
        for (view, core) in pre {
            assert_eq!(Precondition::from(view), core);
        }
        let claims = [
            (ClaimOutcome::Run, ClaimView::Run),
            (ClaimOutcome::AlreadyDone, ClaimView::AlreadyDone),
            (
                ClaimOutcome::StoppedForVerification,
                ClaimView::StoppedForVerification,
            ),
            (ClaimOutcome::Undone, ClaimView::Undone),
            (ClaimOutcome::WaitingForBackup, ClaimView::WaitingForBackup),
        ];
        for (core, view) in claims {
            assert_eq!(ClaimView::from(core), view);
        }
    }

    #[test]
    fn task_state_names_are_stable() {
        use scissors_core::model::DeviceId;
        let table = [
            (TaskState::Pending, "pending"),
            (
                TaskState::Claimed {
                    device: DeviceId("d".into()),
                },
                "claimed",
            ),
            (TaskState::Running { attempt: 1 }, "running"),
            (TaskState::Done, "done"),
            (
                TaskState::Waiting(scissors_core::tasks::WaitReason::User),
                "waiting",
            ),
            (
                TaskState::RetryAt {
                    attempt: 1,
                    at: now(),
                },
                "retry_at",
            ),
            (
                TaskState::CouldntFinish { reason: "x".into() },
                "couldnt_finish",
            ),
            (TaskState::Cancelled, "cancelled"),
            (TaskState::Opened, "opened"),
            (TaskState::Skipped, "skipped"),
            (TaskState::SentUnconfirmed, "sent_unconfirmed"),
            (TaskState::RecheckAfterUndo, "recheck_after_undo"),
            (
                TaskState::StoppedForVerification,
                "stopped_for_verification",
            ),
        ];
        for (state, name) in table {
            assert_eq!(state_name(&state), name);
        }
        assert_eq!(CHANGED_SINCE_DECISION, "changed_since_decision");
    }

    #[test]
    fn wait_reason_keys_are_stable() {
        use scissors_core::tasks::WaitReason;
        let table = [
            (WaitReason::Connection, "connection"),
            (WaitReason::Sync, "sync"),
            (WaitReason::Permission, "permission"),
            (WaitReason::SignIn(Network::Mastodon), "sign_in"),
            (WaitReason::Device("ipad".into()), "device"),
            (WaitReason::User, "user"),
        ];
        for (reason, key) in table {
            assert_eq!(wait_reason_name(&reason), key);
        }
    }

    #[test]
    fn task_view_has_a_wait_reason_only_while_waiting() {
        use scissors_core::decisions::DecisionId;
        use scissors_core::tasks::{TaskMode, WaitReason};
        let g = Graph::default();
        let task = |state| Task {
            id: TaskId("t".into()),
            decision: DecisionId("d".into()),
            kind: TaskKind::Backup {
                records: vec![RecordId("contacts:a".into())],
            },
            mode: TaskMode::Background,
            state,
        };
        let waiting = task_view(&task(TaskState::Waiting(WaitReason::Permission)), &g, None);
        assert_eq!(waiting.state, "waiting");
        assert_eq!(waiting.wait_reason.as_deref(), Some("permission"));
        for state in [
            TaskState::Pending,
            TaskState::Done,
            TaskState::CouldntFinish { reason: "x".into() },
        ] {
            assert_eq!(task_view(&task(state), &g, None).wait_reason, None);
        }
        // A delete held by the backup-first order says why.
        let held = task_view(&task(TaskState::Pending), &g, Some(Hold::BackupFailed));
        assert_eq!(held.state, "pending");
        assert_eq!(held.wait_reason.as_deref(), Some("backup_failed"));
    }

    #[test]
    fn hold_keys_are_stable() {
        let table = [
            (Hold::WaitingForBackup, "waiting_for_backup"),
            (Hold::BackupFailed, "backup_failed"),
            (Hold::WaitingForCombine, "waiting_for_combine"),
            (Hold::CombineFailed, "combine_failed"),
            (Hold::MissingBackup, "missing_backup"),
            (Hold::MissingCombine, "missing_combine"),
        ];
        for (hold, key) in table {
            assert_eq!(hold_name(hold), key);
        }
    }

    #[test]
    fn link_confidence_names_are_stable() {
        assert_eq!(confidence_name(LinkConfidence::StableId), "stable_id");
        assert_eq!(confidence_name(LinkConfidence::Handle), "handle");
        assert_eq!(
            confidence_name(LinkConfidence::FindManually),
            "find_manually"
        );
    }

    #[test]
    fn retry_jitter_stays_within_bounds_and_varies() {
        let js: Vec<f64> = (0..50)
            .map(|i| jitter_for(&TaskId(format!("task-{i}"))))
            .collect();
        assert!(js.iter().all(|j| (0.0..RETRY_JITTER).contains(j)));
        assert!(js.windows(2).any(|w| w[0] != w[1]));
    }

    mod restart {
        use super::*;
        use crate::{LogStoreCallback, SessionConfig, SnapshotStoreCallback, StoreFailure};
        use scissors_core::integrity::Reconciliation;
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct MemLog(Mutex<Vec<Vec<u8>>>);
        impl LogStoreCallback for MemLog {
            fn append_durable(&self, e: Vec<u8>) -> Result<(), StoreFailure> {
                self.0.lock().unwrap().push(e);
                Ok(())
            }
            fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreFailure> {
                Ok(self.0.lock().unwrap().clone())
            }
            fn discard_last(&self) -> Result<(), StoreFailure> {
                self.0.lock().unwrap().pop();
                Ok(())
            }
        }
        #[derive(Default)]
        struct MemSnaps(Mutex<Option<Vec<u8>>>);
        impl SnapshotStoreCallback for MemSnaps {
            fn read(&self) -> Result<Option<Vec<u8>>, StoreFailure> {
                Ok(self.0.lock().unwrap().clone())
            }
            fn write_atomic(&self, b: Vec<u8>) -> Result<(), StoreFailure> {
                *self.0.lock().unwrap() = Some(b);
                Ok(())
            }
        }

        fn open(log: &Arc<MemLog>, snaps: &Arc<MemSnaps>) -> Arc<ScissorsSession> {
            let config = SessionConfig {
                device_id: "d".into(),
                default_country: "US".into(),
                batch_seed: 3,
            };
            ScissorsSession::open(config, log.clone(), snaps.clone(), vec![5; 32]).unwrap()
        }

        fn state(s: &ScissorsSession, id: &str) -> String {
            s.tasks()
                .unwrap()
                .into_iter()
                .find(|t| t.id == id)
                .unwrap()
                .state
        }

        /// Plan-1 Critical 2 through the FFI: a report that was running when
        /// the app died may have been sent, so after reopening it is "sent,
        /// not confirmed" and is never offered, claimed or retried again.
        /// Written in Rust because the FFI can't take in network records yet.
        #[test]
        fn restart_mid_report_is_never_resent() {
            let (log, snaps) = (Arc::new(MemLog::default()), Arc::new(MemSnaps::default()));
            let session = open(&log, &snaps);
            let mut bot = record("bot", Source::Network(Network::Mastodon));
            bot.account_created = Some(Timestamp(now().0 - 86_400 * 5));
            bot.default_avatar = true;
            bot.phones.clear();
            {
                let mut st = session.inner.lock().unwrap();
                st.session
                    .absorb(Reconciliation {
                        added: vec![bot],
                        updated: vec![],
                        verified_cuts: vec![],
                        cards: vec![],
                        os_joined: vec![],
                    })
                    .unwrap();
            }
            let cards = session.next_batch(now().0).unwrap();
            let card = cards
                .iter()
                .find(|c| c.kind == CardKindView::Bot)
                .expect("a bot card");
            let cut = ActionInput::Cut {
                confirmed: true,
                report: true,
                already_removed_on: None,
            };
            session.decide(card.handle.clone(), cut, now().0).unwrap();
            let report = session
                .tasks()
                .unwrap()
                .into_iter()
                .find(|t| matches!(t.kind, TaskKindView::ApiReport { .. }))
                .expect("a report task");
            let plan = session.start_processing().unwrap();
            assert!(plan.background.contains(&report.id));
            assert_eq!(
                session
                    .claim(report.id.clone(), PreconditionView::Ok)
                    .unwrap(),
                ClaimView::Run
            );
            assert_eq!(state(&session, &report.id), "running");

            // The app dies; the next launch reopens from the stores.
            let reopened = open(&log, &snaps);
            assert_eq!(state(&reopened, &report.id), "sent_unconfirmed");
            let plan = reopened.start_processing().unwrap();
            for list in [&plan.background, &plan.user_steps, &plan.recheck] {
                assert!(!list.contains(&report.id));
            }
            assert!(reopened.due_retries(i64::MAX).unwrap().is_empty());
            assert!(matches!(
                reopened.claim(report.id.clone(), PreconditionView::Ok),
                Err(FfiError::WrongTaskState)
            ));
        }
    }
}

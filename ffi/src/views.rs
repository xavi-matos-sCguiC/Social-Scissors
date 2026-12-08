//! The deck over FFI: card views, decide, guards, breaks and undo. Every
//! string the app shows comes from the core (`card_title`, `labels`,
//! `source_label`, `guard_copy`, `break_copy`, the signal reason texts);
//! nothing here words user copy. Nothing here logs record contents.

use scissors_core::decisions::{Action, LogStore, MergeResolution};
use scissors_core::deck::batch::CardPool;
use scissors_core::deck::cards::{
    card_ref, card_title, network_from_key, Card, CardKind, CardRef, VerificationKind,
};
use scissors_core::deck::labels::{source_label, DirectionLabels};
use scissors_core::graph::Graph;
use scissors_core::guards::{break_copy, guard_copy, BreakKind, Guard};
use scissors_core::model::{
    AccountRef, Answer, Channel, FrequencyAnswer, NodeId, Record, RecordId, Source,
};
use scissors_core::signals::bots::{assess_bot, bot_reason_text};
use scissors_core::signals::duplicates::evidence_text;
use scissors_core::signals::freshness::{familiar_reason_text, freshness, Freshness};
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
        st.persist()?;
        Ok(views)
    }

    /// Decides on the card `handle` names, if it is still open; a card that
    /// left the pool (decided, or its person gone or under verification)
    /// is `UnknownCard`. The decision is durable in the log before this
    /// returns `Recorded`; a guard or a missing answer writes nothing.
    /// Writes the snapshot before returning (R10).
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
        st.persist()?;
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
        st.persist()?;
        Ok(brk.map(break_view))
    }

    /// The user dismissed the break suggestion; the mistake count restarts.
    /// Writes the snapshot before returning (R10).
    pub fn keep_going(&self) -> Result<(), FfiError> {
        let mut st = self.lock()?;
        st.session.keep_going();
        st.persist()
    }

    /// Undoes the most recent decision. Writes the snapshot before returning (R10).
    pub fn undo_last(&self, now: i64) -> Result<(), FfiError> {
        let mut st = self.lock()?;
        st.session.undo_last(Timestamp(now))?;
        st.last_guard = None;
        st.persist()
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
}

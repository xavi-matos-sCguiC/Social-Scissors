//! The session facade: the surface the apps bind to. It ties the graph,
//! signals, deck, decision log, guards and task queue together.

use std::collections::{BTreeMap, BTreeSet};

use rand::{RngCore, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};

use crate::config::{FREQUENCY_REASK_DAYS, SUSPECT_DROP_FRACTION, SUSPECT_DROP_MIN};
use crate::decisions::log::LogEntry;
use crate::decisions::{
    Action, Decision, DecisionId, DecisionLog, LogError, LogStore, MergeResolution,
};
use crate::deck::batch::{compose_batch, Batch, CalibrationHistory, CardPool};
use crate::deck::cards::{
    card_ref, classify_node, same_verification, Card, CardKind, CardRef, VerificationKind,
};
use crate::deck::labels::{labels, DirectionLabels};
use crate::graph::{Graph, GraphError};
use crate::guards::{guard_for, BreakKind, Guard, GuardSession};
use crate::integrity::{self, in_source, ReadScope, Reconciliation, SourceSummary};
use crate::model::{Answer, DeviceId, Node, NodeId, Record, RecordId, Source};
use crate::persist::ReplayReport;
use crate::signals::duplicates::{find_merge_suggestions_excluding, MergeSuggestion};
use crate::tasks::queue::Queue;
use crate::tasks::{tasks_for, LinkOutAction, TaskKind};
use crate::time::Timestamp;

#[derive(Debug, Clone, PartialEq)]
pub enum DecideOutcome {
    Recorded { tasks: usize },
    NeedsConfirmation(Guard),
    NeedsAnswerFirst,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Log(#[from] LogError),
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("the card refers to people no longer in the graph")]
    UnknownCard,
    #[error("this decision changed the graph before a restart and can't be undone now")]
    CannotUndoAfterRestart,
    /// A source re-read changed the graph after this decision; restoring its
    /// snapshot would clobber that change.
    #[error("the people involved changed since this decision, so it can't be undone here")]
    CannotUndoGraphChanged,
    #[error("this decision doesn't fit the card: {0}")]
    InvalidDecision(InvalidDecision),
    /// A graph change was refused. `decide` validates first, so this should be unreachable.
    #[error(transparent)]
    Graph(#[from] GraphError),
}

/// Why `decide` refused a decision. Nothing is logged for a refused decision.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidDecision {
    #[error("this card doesn't offer that action")]
    ActionNotForCard,
    #[error("combining needs at least two copies")]
    CombineNeedsTwo,
    #[error("{0:?} is not on this card")]
    CombineRecordNotOnCard(RecordId),
    #[error("the account to keep them in holds none of the chosen copies")]
    CombineKeepInNotChosen,
    #[error("{0:?} is in a read-only account and can't be combined")]
    CombineReadOnly(RecordId),
    #[error("{0:?} is not one of the versions on this card")]
    VersionNotOnCard(RecordId),
    #[error("{0:?} is chosen more than once")]
    CombineDuplicate(RecordId),
    #[error("{0:?} is not an address-book contact, so it can't be combined")]
    CombineNotAContact(RecordId),
    #[error("{0:?} was already decided on, so it can't be merged")]
    MergeIncludesDecided(NodeId),
}

/// What a decision's graph effect replaced: the previous value of every node
/// and record it touched (`None` when it did not exist before).
///
/// Public only so it can sit in a [`SessionSnapshot`](crate::persist::SessionSnapshot);
/// its contents are opaque outside the core.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphUndo {
    nodes: Vec<(NodeId, Option<Node>)>,
    records: Vec<(RecordId, Option<Record>)>,
}

/// The last final decision about a record a verified cut removed from the
/// graph.
///
/// Public only so it can sit in a [`SessionSnapshot`](crate::persist::SessionSnapshot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemovedDecision {
    /// Which decision: an undo forgets exactly the records it decided.
    pub id: DecisionId,
    pub action: Action,
    pub at: Timestamp,
}

/// How to reverse a decision's graph effect.
///
/// Public only so it can sit in a [`SessionSnapshot`](crate::persist::SessionSnapshot);
/// apps store the snapshot as bytes and never build one of these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UndoInfo {
    /// An answer only touches one field: put the previous value back, on
    /// whichever node now holds the person, leaving the rest of the graph alone.
    Answer {
        node: NodeId,
        records: Vec<RecordId>,
        set: Answer,
        prev: Option<Answer>,
    },
    /// A structural change (merge, let go). Its snapshot is valid only while
    /// the graph is still at `generation`.
    Structural { snap: GraphUndo, generation: u64 },
    /// A mass disappearance expanded into single cards: the cards this
    /// expansion added (ones already present are not listed). The graph is
    /// untouched.
    Expanded { children: Vec<CardRef> },
}

// Fields are `pub(crate)` so `persist` can snapshot and rebuild a session.
pub struct Session<S: LogStore> {
    pub(crate) graph: Graph,
    pub(crate) log: DecisionLog<S>,
    pub(crate) device: DeviceId,
    /// Batch composition only.
    pub(crate) rng: ChaCha8Rng,
    /// The seed `rng` was first drawn from; a restore re-seeds from it.
    pub(crate) batch_seed: u64,
    /// Decision ids only; the app passes OS entropy so ids never repeat across launches.
    pub(crate) ids: Box<dyn RngCore + Send>,
    pub(crate) default_country: String,
    pub(crate) queue: Queue,
    pub(crate) guards: GuardSession,
    pub(crate) history: CalibrationHistory,
    /// Verification cards from reconciliation, kept until decided.
    pub(crate) verifications: Vec<Card>,
    pub(crate) undo: BTreeMap<DecisionId, UndoInfo>,
    /// Bumped by every source re-read that changes the graph (`absorb`).
    /// Decisions can't change the graph between a decision and its undo,
    /// because undo is last-in first-out.
    pub(crate) generation: u64,
    /// The last final decision about each record a verified cut removed from
    /// the graph, so a re-read that finds it again can tell it reappeared.
    /// Cleared when the record comes back.
    pub(crate) removed_decisions: BTreeMap<RecordId, RemovedDecision>,
}

/// Later and Check hand the card back; it returns marked "Back from earlier".
fn is_returning_action(a: &Action) -> bool {
    matches!(a, Action::Later | Action::Check)
}

/// Actions whose graph effect needs a `GraphUndo` snapshot to be reversed.
fn has_graph_effect(a: &Action) -> bool {
    matches!(
        a,
        Action::SamePerson(_) | Action::Answer(_) | Action::LetGo | Action::ReviewIndividually
    )
}

/// Still to be swiped: undecided, returning, or only answered so far.
fn is_open(latest: Option<&Decision>) -> bool {
    latest.is_none_or(|d| is_returning_action(&d.action) || matches!(d.action, Action::Answer(_)))
}

/// The single cards a mass disappearance expands into: one per record, at
/// the same time, with nothing decided before.
fn mass_children(mass: &Card) -> Vec<Card> {
    let Card::Verification { records, at, .. } = mass else {
        return vec![];
    };
    records
        .iter()
        .map(|r| Card::Verification {
            kind: VerificationKind::Disappeared {
                decided_keep_at: None,
            },
            records: vec![r.clone()],
            at: *at,
        })
        .collect()
}

fn card_nodes(c: &Card, g: &Graph) -> Vec<NodeId> {
    match c {
        Card::Node { node, .. } => vec![node.clone()],
        Card::Merge(m) => m.nodes.clone(),
        Card::Verification { records, .. } => {
            let mut out: Vec<NodeId> = vec![];
            for r in records {
                if let Some(n) = g.node_of(r) {
                    if !out.contains(n) {
                        out.push(n.clone());
                    }
                }
            }
            out
        }
    }
}

impl<S: LogStore> Session<S> {
    pub fn new(
        graph: Graph,
        log: DecisionLog<S>,
        device: DeviceId,
        seed: u64,
        ids: Box<dyn RngCore + Send>,
        default_country: String,
    ) -> Self {
        Self {
            graph,
            log,
            device,
            rng: ChaCha8Rng::seed_from_u64(seed),
            batch_seed: seed,
            ids,
            default_country,
            queue: Queue::new(),
            guards: GuardSession::default(),
            history: CalibrationHistory::default(),
            verifications: vec![],
            undo: BTreeMap::new(),
            generation: 0,
            removed_decisions: BTreeMap::new(),
        }
    }

    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The device this session runs on, for claiming tasks.
    pub fn device(&self) -> &DeviceId {
        &self.device
    }

    pub fn log(&self) -> &DecisionLog<S> {
        &self.log
    }

    /// Latest non-undone decision per card, in one pass (same answer as
    /// `DecisionLog::latest_for`, without its per-card scan).
    fn latest_by_card(&self) -> BTreeMap<CardRef, &Decision> {
        let ds = self.log.decisions();
        let undone: BTreeSet<&DecisionId> = ds.iter().filter_map(|d| d.undoes.as_ref()).collect();
        let mut out = BTreeMap::new();
        for d in ds {
            if d.undoes.is_none() && !undone.contains(&d.id) {
                out.insert(d.card.clone(), d);
            }
        }
        out
    }

    /// People with a final decision, or with removals still queued. They are
    /// not offered for a merge, and a merge that includes one is refused: the
    /// merged node would inherit their decision.
    fn decided_nodes(&self, latest: &BTreeMap<CardRef, &Decision>) -> BTreeSet<NodeId> {
        let mut decided: BTreeSet<NodeId> = latest
            .iter()
            .filter_map(|(r, d)| match r {
                CardRef::Node(n) if !is_open(Some(d)) => Some(n.clone()),
                _ => None,
            })
            .collect();
        for t in self.queue.tasks() {
            let removes = match &t.kind {
                TaskKind::LinkOut {
                    action: LinkOutAction::Refollow,
                    ..
                } => None,
                TaskKind::DeleteContact { record, .. }
                | TaskKind::LinkOut { record, .. }
                | TaskKind::DeleteTelegramContact { record }
                | TaskKind::ManualContactRemoval { record, .. }
                | TaskKind::VerifyRemoval { record, .. } => Some(record),
                _ => None,
            };
            if let Some(n) = removes
                .filter(|_| !t.state.is_settled())
                .and_then(|r| self.graph.node_of(r))
            {
                decided.insert(n.clone());
            }
        }
        decided
    }

    /// The latest final decision about each record in the graph: on the card
    /// of the node that holds it now, or Keep or Cut on a reappeared card for
    /// it, whichever was logged last. Later, Check and answers are not final.
    fn record_decisions(&self) -> BTreeMap<RecordId, RemovedDecision> {
        let order: BTreeMap<&DecisionId, usize> = self
            .log
            .decisions()
            .into_iter()
            .enumerate()
            .map(|(i, d)| (&d.id, i))
            .collect();
        let mut out: BTreeMap<RecordId, (usize, &Decision)> = BTreeMap::new();
        for (r, d) in self.latest_by_card() {
            if is_open(Some(d)) {
                continue;
            }
            let records: &[RecordId] = match &r {
                CardRef::Node(n) => match self.graph.node(n) {
                    Some(n) => &n.records,
                    None => continue,
                },
                CardRef::Verification(_)
                    if matches!(d.action, Action::Keep { .. } | Action::Cut { .. }) =>
                {
                    match self.verifications.iter().find(|v| card_ref(v) == r) {
                        Some(Card::Verification {
                            kind: VerificationKind::Reappeared,
                            records,
                            ..
                        }) => records,
                        _ => continue,
                    }
                }
                _ => continue,
            };
            let i = order.get(&d.id).copied().unwrap_or(0);
            for rec in records {
                if out.get(rec).is_none_or(|(j, _)| *j < i) {
                    out.insert(rec.clone(), (i, d));
                }
            }
        }
        out.into_iter()
            .map(|(r, (_, d))| {
                let rd = RemovedDecision {
                    id: d.id.clone(),
                    action: d.action.clone(),
                    at: d.at,
                };
                (r, rd)
            })
            .collect()
    }

    /// True while a removal of the record (delete, Telegram delete, or a
    /// link-out that removes a connection) is unsettled.
    fn has_pending_cut(&self, r: &RecordId) -> bool {
        self.queue.tasks().iter().any(|t| {
            let removes = match &t.kind {
                TaskKind::LinkOut {
                    action: LinkOutAction::Refollow,
                    ..
                } => false,
                TaskKind::DeleteContact { record, .. }
                | TaskKind::DeleteTelegramContact { record }
                | TaskKind::LinkOut { record, .. } => record == r,
                _ => false,
            };
            removes && !t.state.is_settled()
        })
    }

    /// Takes in a re-read of a whole source (one contacts account or one
    /// network): compares it with what the graph holds for that source,
    /// absorbs the result and says what changed (§6.7).
    ///
    /// With [`ReadScope::Limited`] only the records given were seen, so the
    /// rest of the source is assumed unchanged and nothing is reported as
    /// gone; new and edited records are still taken in.
    ///
    /// A [`ReadScope::Full`] read that would make too much of the source
    /// disappear unexpectedly (`config::SUSPECT_DROP_FRACTION`, at least
    /// `SUSPECT_DROP_MIN`, or every known record when any loss is
    /// unexpected) is taken in as `Limited` and reported as
    /// `SourceSummary::suspect_drop`: a revoked permission, a signed-out
    /// account or a sync in progress must not verify cuts or offer to let
    /// people go. Records the user cut (decided or still being removed) are
    /// expected to go and don't count. [`ReadScope::AccountRemoved`] skips
    /// the guard.
    pub fn reconcile_source(
        &mut self,
        source: &Source,
        fresh: Vec<Record>,
        scope: ReadScope,
        now: Timestamp,
    ) -> Result<SourceSummary, SessionError> {
        self.reconcile_source_joined(source, fresh, scope, now, Vec::new())
    }

    /// Like [`Session::reconcile_source`], plus groups of record ids the OS
    /// already unifies into one contact (iOS linked contacts). Each group
    /// becomes one person, as Android aggregates do; ids not in the graph
    /// are ignored.
    pub fn reconcile_source_joined(
        &mut self,
        source: &Source,
        fresh: Vec<Record>,
        scope: ReadScope,
        now: Timestamp,
        joined: Vec<Vec<RecordId>>,
    ) -> Result<SourceSummary, SessionError> {
        // A delete or combine of a record that changed since its decision
        // must not run (§11.1): the next claim stops it.
        {
            let seen: BTreeMap<&RecordId, u64> = fresh.iter().map(|r| (&r.id, r.version)).collect();
            self.queue
                .mark_changed(&|r: &RecordId| seen.get(r).copied());
        }
        let known: Vec<&Record> = self
            .graph
            .all_records()
            .filter(|r| in_source(r, source))
            .collect();
        let in_graph = self.record_decisions();
        let suspect_drop = scope == ReadScope::Full && {
            let seen: BTreeSet<&RecordId> = fresh.iter().map(|r| &r.id).collect();
            let survivors = known.iter().filter(|r| seen.contains(&r.id)).count();
            // Cuts the user made are expected to go; anything else is not.
            let unexpected = known
                .iter()
                .filter(|r| !seen.contains(&r.id))
                .filter(|r| {
                    let cut = matches!(
                        in_graph.get(&r.id),
                        Some(RemovedDecision {
                            action: Action::Cut { .. },
                            ..
                        })
                    );
                    !cut && !self.has_pending_cut(&r.id)
                })
                .count();
            unexpected > 0
                && (survivors == 0
                    || (unexpected >= SUSPECT_DROP_MIN
                        && unexpected as f64 >= SUSPECT_DROP_FRACTION * known.len() as f64))
        };
        // A suspect read is not trusted to show what is gone.
        let scope = if suspect_drop {
            ReadScope::Limited
        } else {
            scope
        };
        let fresh = match scope {
            ReadScope::Full | ReadScope::AccountRemoved => fresh,
            ReadScope::Limited => {
                let seen: BTreeSet<&RecordId> = fresh.iter().map(|r| &r.id).collect();
                let unseen: Vec<Record> = known
                    .iter()
                    .filter(|r| !seen.contains(&r.id))
                    .map(|r| (*r).clone())
                    .collect();
                let mut all = fresh;
                all.extend(unseen);
                all
            }
        };
        let decided = |r: &RecordId| {
            let d = if self.graph.record(r).is_some() {
                in_graph.get(r)
            } else {
                self.removed_decisions.get(r)
            };
            d.map(|d| (d.action.clone(), d.at))
        };
        let pending_cut = |r: &RecordId| self.has_pending_cut(r);
        let mut rec = integrity::reconcile(source, &known, &fresh, &decided, &pending_cut, now);
        rec.os_joined
            .extend(joined.into_iter().filter(|g| g.len() >= 2));
        let summary = SourceSummary {
            added: rec.added.len(),
            updated: rec.updated.len(),
            verified_cuts: rec.verified_cuts.len(),
            new_cards: 0,
            suspect_drop,
        };
        let before = self.verifications.len();
        self.absorb(rec)?;
        Ok(SourceSummary {
            new_cards: self.verifications.len() - before,
            ..summary
        })
    }

    /// Every candidate card: open node cards, merge suggestions, and stored
    /// verification cards. Returning cards come last.
    pub fn pool(&self, now: Timestamp) -> CardPool {
        let latest = self.latest_by_card();
        let dismissed: BTreeSet<Vec<NodeId>> = latest
            .iter()
            .filter_map(|(r, d)| match r {
                CardRef::Merge(nodes) if d.action == Action::DifferentPeople => Some(nodes.clone()),
                _ => None,
            })
            .collect();

        let mut candidates: Vec<Card> = self
            .graph
            .nodes()
            .map(|n| Card::Node {
                node: n.id.clone(),
                kind: classify_node(&self.graph, &n.id, now),
            })
            .collect();
        let decided = self.decided_nodes(&latest);
        candidates.extend(
            find_merge_suggestions_excluding(
                &self.graph,
                &self.default_country,
                &dismissed,
                &decided,
            )
            .into_iter()
            .map(Card::Merge),
        );
        candidates.extend(self.verifications.iter().cloned());

        let (mut fresh, mut returning) = (vec![], vec![]);
        for c in candidates {
            let d = latest.get(&card_ref(&c)).copied();
            if !is_open(d) {
                continue;
            }
            if d.is_some_and(|d| is_returning_action(&d.action)) {
                returning.push(c);
            } else {
                fresh.push(c);
            }
        }
        fresh.extend(returning);

        let mut held_records = BTreeMap::new();
        for c in &fresh {
            for n in card_nodes(c, &self.graph) {
                if let Some(node) = self.graph.node(&n) {
                    held_records.insert(n, node.records.clone());
                }
            }
        }
        // Open verification cards hold their records out of node cards.
        for c in &fresh {
            if let Card::Verification { records, .. } = c {
                for r in records {
                    if let Some(n) = self.graph.node_of(r) {
                        if let Some(node) = self.graph.node(n) {
                            held_records.insert(n.clone(), node.records.clone());
                        }
                    }
                }
            }
        }
        CardPool {
            cards: fresh,
            held_records,
        }
    }

    /// True when the card was put off with Later or Check ("Back from earlier").
    pub fn is_returning(&self, c: &Card) -> bool {
        self.log
            .latest_for(&card_ref(c))
            .is_some_and(|d| is_returning_action(&d.action))
    }

    pub fn next_batch(&mut self, now: Timestamp) -> Batch {
        let pool = self.pool(now);
        compose_batch(&pool, &mut self.history, &mut self.rng, now)
    }

    pub fn labels(&self, c: &Card) -> DirectionLabels {
        labels(c, &self.graph)
    }

    /// True when a Keep or Cut on this card would first need a frequency
    /// answer: an unclear person with no live answer. The kind comes from
    /// the graph now, not from the card the caller holds.
    pub fn needs_answer(&self, c: &Card, now: Timestamp) -> bool {
        match c {
            Card::Node { node, .. } => {
                classify_node(&self.graph, node, now) == CardKind::Unclear
                    && !self.has_live_answer(node, now)
            }
            _ => false,
        }
    }

    fn has_live_answer(&self, n: &NodeId, now: Timestamp) -> bool {
        self.graph
            .node(n)
            .and_then(|n| n.answer.as_ref())
            .is_some_and(|a| Timestamp::days_between(a.at, now) <= FREQUENCY_REASK_DAYS)
    }

    fn graph_undo(&self, nodes: &[NodeId], records: &[RecordId]) -> GraphUndo {
        GraphUndo {
            nodes: nodes
                .iter()
                .map(|n| (n.clone(), self.graph.node(n).cloned()))
                .collect(),
            records: records
                .iter()
                .map(|r| (r.clone(), self.graph.record(r).cloned()))
                .collect(),
        }
    }

    fn apply_undo(&mut self, u: UndoInfo) {
        match u {
            UndoInfo::Structural { snap, .. } => self.restore_snapshot(snap),
            UndoInfo::Expanded { children } => {
                let gone: BTreeSet<&CardRef> = children.iter().collect();
                self.verifications.retain(|v| !gone.contains(&card_ref(v)));
            }
            UndoInfo::Answer {
                node,
                records,
                set,
                prev,
            } => {
                let holder = if self.graph.node(&node).is_some() {
                    Some(node)
                } else {
                    records.iter().find_map(|r| self.graph.node_of(r)).cloned()
                };
                if let Some(h) = holder {
                    // Only if the node still carries this decision's answer.
                    if self.graph.node(&h).and_then(|n| n.answer.as_ref()) == Some(&set) {
                        self.graph.set_answer(&h, prev);
                    }
                }
            }
        }
    }

    fn restore_snapshot(&mut self, u: GraphUndo) {
        for (_, r) in u.records {
            if let Some(r) = r {
                self.graph.restore_record(r);
            }
        }
        for (id, n) in &u.nodes {
            if n.is_none() {
                self.graph.remove_node(id);
            }
        }
        for (_, n) in u.nodes {
            if let Some(n) = n {
                self.graph.restore_node(n);
            }
        }
    }

    /// Applies a recorded decision's graph effect and returns what it replaced.
    fn apply_graph_effect(
        &mut self,
        c: &Card,
        a: &Action,
        now: Timestamp,
    ) -> Result<Option<UndoInfo>, GraphError> {
        let structural = |snap| UndoInfo::Structural {
            snap,
            generation: self.generation,
        };
        match (c, a) {
            (Card::Merge(m), Action::SamePerson(res)) => {
                let nodes: Vec<NodeId> = m
                    .nodes
                    .iter()
                    .filter(|n| self.graph.node(n).is_some())
                    .cloned()
                    .collect();
                if nodes.is_empty() {
                    return Ok(None);
                }
                let undo = self.graph_undo(&nodes, &[]);
                let target = self.graph.merge(&nodes)?;
                let all: Vec<RecordId> = self
                    .graph
                    .node(&target)
                    .map(|n| n.records.clone())
                    .unwrap_or_default();
                match res {
                    MergeResolution::PlatformLink => {}
                    MergeResolution::SoftLink => self.graph.add_soft_link(&target, all, now)?,
                    MergeResolution::Combine { chosen, keep_in } => {
                        let mut linked: Vec<RecordId> = all
                            .iter()
                            .filter(|r| !chosen.contains(r))
                            .cloned()
                            .collect();
                        if !linked.is_empty() {
                            let kept = chosen.iter().find(|r| {
                                matches!(self.graph.record(r).map(|r| &r.source),
                                    Some(Source::Contacts(acct)) if acct.id == keep_in.id)
                            });
                            linked.extend(kept.cloned());
                            self.graph.add_soft_link(&target, linked, now)?;
                        }
                    }
                }
                Ok(Some(structural(undo)))
            }
            (Card::Node { node, .. }, Action::Answer(ans)) => {
                let Some(n) = self.graph.node(node) else {
                    return Ok(None);
                };
                let undo = UndoInfo::Answer {
                    node: node.clone(),
                    records: n.records.clone(),
                    set: ans.clone(),
                    prev: n.answer.clone(),
                };
                self.graph.set_answer(node, Some(ans.clone()));
                Ok(Some(undo))
            }
            (Card::Verification { records, .. }, Action::LetGo) => {
                // remove_record also prunes soft links held on other nodes.
                let mut nodes = card_nodes(c, &self.graph);
                for n in self.graph.nodes() {
                    let refers = n
                        .soft_links
                        .iter()
                        .any(|l| l.records.iter().any(|r| records.contains(r)));
                    if refers && !nodes.contains(&n.id) {
                        nodes.push(n.id.clone());
                    }
                }
                let undo = self.graph_undo(&nodes, records);
                for r in records {
                    self.graph.remove_record(r);
                }
                Ok(Some(structural(undo)))
            }
            (
                Card::Verification {
                    kind: VerificationKind::MassDisappearance { .. },
                    ..
                },
                Action::ReviewIndividually,
            ) => {
                // Hash each card once: a mass card can hold thousands of records.
                let mut seen: BTreeSet<CardRef> = self.verifications.iter().map(card_ref).collect();
                let mut children = vec![];
                for child in mass_children(c) {
                    let key = card_ref(&child);
                    if seen.insert(key.clone()) {
                        self.verifications.push(child);
                        children.push(key);
                    }
                }
                Ok(Some(UndoInfo::Expanded { children }))
            }
            _ => Ok(None),
        }
    }

    /// Checks that the action is one this card offers and, for a combine,
    /// that the copies and account make sense (§6.2, §6.8, §11.6).
    fn validate(&self, c: &Card, a: &Action) -> Result<(), InvalidDecision> {
        use Action as A;
        let deferral = matches!(a, A::Later | A::Check);
        let fits = deferral
            || match c {
                Card::Node { .. } => {
                    matches!(a, A::Keep { .. } | A::Cut { .. } | A::Answer(_))
                }
                Card::Merge(_) => matches!(a, A::SamePerson(_) | A::DifferentPeople),
                Card::Verification { kind, .. } => match kind {
                    VerificationKind::Disappeared { .. } => matches!(a, A::Restore | A::LetGo),
                    VerificationKind::MassDisappearance { .. } => {
                        matches!(a, A::Restore | A::LetGo | A::ReviewIndividually)
                    }
                    VerificationKind::Reappeared => matches!(a, A::Keep { .. } | A::Cut { .. }),
                    VerificationKind::ConflictingEdit => {
                        matches!(a, A::KeepOneVersion(_) | A::KeepBoth | A::Separate)
                    }
                },
            };
        if !fits {
            return Err(InvalidDecision::ActionNotForCard);
        }
        let decided = match c {
            Card::Merge(_) => self.decided_nodes(&self.latest_by_card()),
            _ => BTreeSet::new(),
        };
        match (c, a) {
            (Card::Verification { records, .. }, A::KeepOneVersion(r)) if !records.contains(r) => {
                Err(InvalidDecision::VersionNotOnCard(r.clone()))
            }
            (Card::Merge(m), A::SamePerson(_)) if m.nodes.iter().any(|n| decided.contains(n)) => {
                let n = m
                    .nodes
                    .iter()
                    .find(|n| decided.contains(*n))
                    .expect("checked");
                Err(InvalidDecision::MergeIncludesDecided(n.clone()))
            }
            (Card::Merge(m), A::SamePerson(MergeResolution::Combine { chosen, keep_in })) => {
                let on_card: Vec<&RecordId> = m
                    .nodes
                    .iter()
                    .filter_map(|n| self.graph.node(n))
                    .flat_map(|n| n.records.iter())
                    .collect();
                let distinct: BTreeSet<&RecordId> = chosen.iter().collect();
                if distinct.len() < 2 {
                    return Err(InvalidDecision::CombineNeedsTwo);
                }
                let mut seen: BTreeSet<&RecordId> = BTreeSet::new();
                if let Some(r) = chosen.iter().find(|r| !seen.insert(r)) {
                    return Err(InvalidDecision::CombineDuplicate(r.clone()));
                }
                if let Some(r) = chosen.iter().find(|r| !on_card.contains(r)) {
                    return Err(InvalidDecision::CombineRecordNotOnCard(r.clone()));
                }
                let is_contact = |r: &RecordId| {
                    matches!(
                        self.graph.record(r).map(|r| &r.source),
                        Some(Source::Contacts(_))
                    )
                };
                if let Some(r) = chosen.iter().find(|r| !is_contact(r)) {
                    return Err(InvalidDecision::CombineNotAContact(r.clone()));
                }
                let read_only = |r: &RecordId| {
                    matches!(self.graph.record(r).map(|r| &r.source),
                        Some(Source::Contacts(acct)) if acct.read_only)
                };
                // A chosen read-only copy first, then any on the card: §6.8
                // offers only "Keep both copies" when one record can't change.
                let ro = chosen
                    .iter()
                    .find(|r| read_only(r))
                    .or_else(|| on_card.iter().copied().find(|r| read_only(r)));
                if let Some(r) = ro {
                    return Err(InvalidDecision::CombineReadOnly(r.clone()));
                }
                let kept = chosen.iter().any(|r| {
                    matches!(self.graph.record(r).map(|r| &r.source),
                        Some(Source::Contacts(acct)) if acct.id == keep_in.id)
                });
                if !kept {
                    return Err(InvalidDecision::CombineKeepInNotChosen);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn decide(
        &mut self,
        c: &Card,
        a: Action,
        now: Timestamp,
    ) -> Result<DecideOutcome, SessionError> {
        let known = match c {
            Card::Node { node, .. } => self.graph.node(node).is_some(),
            Card::Merge(m) => m.nodes.iter().all(|n| self.graph.node(n).is_some()),
            Card::Verification { .. } => true,
        };
        if !known {
            return Err(SessionError::UnknownCard);
        }
        self.validate(c, &a)
            .map_err(SessionError::InvalidDecision)?;

        // 1. An unclear node needs a frequency answer before a Keep or Cut.
        if self.needs_answer(c, now) && !matches!(a, Action::Later | Action::Answer(_)) {
            return Ok(DecideOutcome::NeedsAnswerFirst);
        }

        // 2. Swipes that look like mistakes ask first; nothing is written.
        if let Some(g) = guard_for(c, &a, &self.graph, now) {
            return Ok(DecideOutcome::NeedsConfirmation(g));
        }

        // 3. The durable log write comes before any other change.
        let d = Decision {
            id: DecisionId::new_id(&mut self.ids),
            card: card_ref(c),
            action: a,
            at: now,
            device: self.device.clone(),
            undoes: None,
        };
        self.log.append(d.clone())?;

        // 4 and 5. Everything after the log write; replay reuses it.
        // `validate` ran first, so a graph error here means a bug: loud in
        // debug builds here, where the decision was just made. Replay
        // reaches `apply_logged` too and must skip such an entry, not panic.
        let applied = self.apply_logged(c, &d, now);
        debug_assert!(
            !matches!(applied, Err(SessionError::Graph(_))),
            "graph effect failed after validation"
        );
        Ok(DecideOutcome::Recorded { tasks: applied? })
    }

    /// Applies a decision already in the log: its graph effect (remembered
    /// for Undo) and its tasks. Returns how many tasks were queued. No
    /// validation or guard runs here: the decision was accepted when logged.
    pub(crate) fn apply_logged(
        &mut self,
        c: &Card,
        d: &Decision,
        now: Timestamp,
    ) -> Result<usize, SessionError> {
        // Graph effects, remembered for Undo. A graph error is surfaced, not
        // a panic across the FFI boundary: `decide` asserts on it in debug
        // builds, replay skips the entry.
        if let Some(u) = self.apply_graph_effect(c, &d.action, now)? {
            self.undo.insert(d.id.clone(), u);
        }

        // Tasks.
        let tasks = tasks_for(d, c, &self.graph, now);
        let n = tasks.len();
        self.queue.enqueue(tasks);
        Ok(n)
    }

    /// Applies a logged undo of `target`: restores the graph and unwinds its
    /// tasks.
    fn apply_logged_undo(&mut self, target: &DecisionId) {
        if let Some(snap) = self.undo.remove(target) {
            self.apply_undo(snap);
        }
        // A removed record no longer carries an undone decision. Matched by
        // id: another decision with the same action and time stays.
        self.removed_decisions.retain(|_, d| &d.id != target);
        // Tasks still running are settled by the queue when they finish.
        self.queue.undo(target, &self.graph);
    }

    /// The card a logged decision was made on, rebuilt from the current
    /// graph and stored verification cards. `None` when its people or its
    /// verification card are gone.
    fn resolve_card(&self, r: &CardRef, at: Timestamp) -> Option<Card> {
        match r {
            CardRef::Node(node) => self.graph.node(node).map(|_| Card::Node {
                node: node.clone(),
                kind: classify_node(&self.graph, node, at),
            }),
            CardRef::Merge(nodes) => {
                if nodes.is_empty() || nodes.iter().any(|n| self.graph.node(n).is_none()) {
                    return None;
                }
                let found = find_merge_suggestions_excluding(
                    &self.graph,
                    &self.default_country,
                    &BTreeSet::new(),
                    &BTreeSet::new(),
                )
                .into_iter()
                .find(|m| card_ref(&Card::Merge(m.clone())) == *r);
                // The people are all still here even if the evidence that
                // suggested the merge is not; only the nodes matter to apply it.
                Some(Card::Merge(found.unwrap_or_else(|| MergeSuggestion {
                    nodes: nodes.clone(),
                    evidence: vec![],
                    phone_nodes: 0,
                    email_nodes: 0,
                    photo_nodes: 0,
                })))
            }
            CardRef::Verification(_) => self
                .verifications
                .iter()
                .find(|v| card_ref(v) == *r)
                .cloned(),
        }
    }

    /// Applies the log entries from `from` on, each exactly once, as they
    /// were applied when first logged: a decision at its own time, an undo by
    /// reversing its target. Unknown entries, and decisions whose card no
    /// longer resolves, are skipped; either way the entry counts as applied
    /// to this session's state.
    pub(crate) fn replay_from(&mut self, from: usize) -> ReplayReport {
        let entries: Vec<LogEntry> = self.log.entries().get(from..).unwrap_or(&[]).to_vec();
        let mut report = ReplayReport::default();
        for e in entries {
            let LogEntry::Known(d) = e else {
                report.skipped += 1;
                continue;
            };
            if let Some(target) = &d.undoes {
                self.apply_logged_undo(target);
                report.applied += 1;
                continue;
            }
            match self.resolve_card(&d.card, d.at) {
                // A graph error is a bug (see `apply_logged`); the entry is
                // counted as skipped rather than refusing the launch.
                Some(c) if self.apply_logged(&c, &d, d.at).is_ok() => report.applied += 1,
                _ => report.skipped += 1,
            }
        }
        report
    }

    pub fn mistake(&mut self, g: &Guard) -> Option<BreakKind> {
        self.guards.record_mistake(g)
    }

    pub fn keep_going(&mut self) {
        self.guards.reset();
    }

    /// Undoes the most recent decision that is not itself an undo and has not
    /// been undone: logs the undo, restores the graph, and unwinds its tasks.
    pub fn undo_last(&mut self, now: Timestamp) -> Result<(), SessionError> {
        let ds = self.log.decisions();
        let undone: BTreeSet<&DecisionId> = ds.iter().filter_map(|d| d.undoes.as_ref()).collect();
        let last = ds
            .iter()
            .rev()
            .find(|d| d.undoes.is_none() && !undone.contains(&d.id))
            .map(|d| (*d).clone())
            .ok_or(SessionError::NothingToUndo)?;
        // Undo info is kept in the session snapshot; a decision without one
        // (an older snapshot, or none) can't have its graph effect reversed.
        if has_graph_effect(&last.action) && !self.undo.contains_key(&last.id) {
            return Err(SessionError::CannotUndoAfterRestart);
        }
        match self.undo.get(&last.id) {
            Some(UndoInfo::Structural { generation, .. }) if *generation != self.generation => {
                return Err(SessionError::CannotUndoGraphChanged);
            }
            // The single cards were already decided on: undoing would drop
            // them and orphan those decisions. Undo order normally undoes
            // them first; a merged log can still order them before this one.
            Some(UndoInfo::Expanded { children }) => {
                let latest = self.latest_by_card();
                if children.iter().any(|r| latest.contains_key(r)) {
                    return Err(SessionError::CannotUndoGraphChanged);
                }
            }
            _ => {}
        }
        let u = Decision {
            id: DecisionId::new_id(&mut self.ids),
            card: last.card.clone(),
            // Ignored on replay because `undoes` is set.
            action: last.action.clone(),
            at: now,
            device: self.device.clone(),
            undoes: Some(last.id.clone()),
        };
        self.log.append(u)?;
        self.apply_logged_undo(&last.id);
        Ok(())
    }

    pub fn queue(&mut self) -> &mut Queue {
        &mut self.queue
    }

    /// Takes in a source re-read: adds and updates go into the graph, new
    /// verification cards wait for the pool, OS-joined records merge into one
    /// node, and verified cuts are finished and removed. Disappeared-but-undecided records stay until Let go.
    pub fn absorb(&mut self, r: Reconciliation) -> Result<(), SessionError> {
        if !(r.added.is_empty() && r.updated.is_empty() && r.verified_cuts.is_empty()) {
            self.generation += 1;
        }
        for rec in r.added {
            // Back in the graph: its own cards carry its decisions again.
            self.removed_decisions.remove(&rec.id);
            self.graph.insert_record(rec);
        }
        for (_, new) in r.updated {
            self.graph.insert_record(new);
        }
        let mut new_cards: Vec<Card> = vec![];
        {
            let latest = self.latest_by_card();
            // Is an earlier card for the same situation still standing for it?
            let covers = |v: &Card| {
                let d = latest.get(&card_ref(v)).copied();
                // Open, or its decision is still being carried out.
                if is_open(d) || d.is_some_and(|d| self.queue.has_unfinished(&d.id)) {
                    return true;
                }
                let Some(d) = d else { return false };
                match v {
                    // A restore or let go settles a disappearance: a later
                    // one is a new occurrence (§6.7).
                    // Expanded: its single cards stand for it while any is open.
                    Card::Verification {
                        kind: VerificationKind::MassDisappearance { .. },
                        ..
                    } if d.action == Action::ReviewIndividually => mass_children(v)
                        .iter()
                        .any(|c| is_open(latest.get(&card_ref(c)).copied())),
                    Card::Verification {
                        kind:
                            VerificationKind::Disappeared { .. }
                            | VerificationKind::MassDisappearance { .. },
                        ..
                    } => false,
                    // Cut again removes it, so coming back again is new; Keep
                    // leaves it in place.
                    Card::Verification {
                        kind: VerificationKind::Reappeared,
                        ..
                    } => !matches!(d.action, Action::Cut { .. }),
                    // Keep one, keep both or separate leave the records as they
                    // are, and every re-read reports the same conflict again.
                    _ => true,
                }
            };
            for c in r.cards {
                let key = card_ref(&c);
                let known = self
                    .verifications
                    .iter()
                    .any(|v| card_ref(v) == key || (same_verification(v, &c) && covers(v)))
                    || new_cards
                        .iter()
                        .any(|v| card_ref(v) == key || same_verification(v, &c));
                if !known {
                    new_cards.push(c);
                }
            }
        }
        self.verifications.extend(new_cards);
        // OS-joined contacts (§6.7) are one person: their nodes join.
        for group in r.os_joined {
            let mut nodes: Vec<NodeId> = vec![];
            for rid in &group {
                if let Some(n) = self.graph.node_of(rid) {
                    if !nodes.contains(n) {
                        nodes.push(n.clone());
                    }
                }
            }
            if nodes.len() >= 2 {
                // Only a real merge changes the graph; a group already in one
                // node (every routine re-read) must not block undo.
                self.generation += 1;
                // Every node was just looked up, so this should not fail.
                self.graph.merge(&nodes)?;
            }
        }
        // Read before any removal: removing one record of a merged node must
        // not hide the node's decision from the others.
        let decisions = if r.verified_cuts.is_empty() {
            BTreeMap::new()
        } else {
            self.record_decisions()
        };
        for id in r.verified_cuts {
            self.queue.mark_verified(&id);
            // An undone cut that had already run is being restored: the
            // person stays in the graph.
            if !self.queue.is_restoring(&id) {
                if let Some(d) = decisions.get(&id) {
                    self.removed_decisions.insert(id.clone(), d.clone());
                }
                self.graph.remove_record(&id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A graph error is unreachable through `decide`/`absorb` (they look nodes up
    /// first), so the `?` mapping is checked through the conversion itself.
    #[test]
    fn graph_errors_convert_to_session_errors() {
        let e: SessionError = GraphError::NothingToMerge.into();
        assert!(matches!(e, SessionError::Graph(GraphError::NothingToMerge)));
    }
}

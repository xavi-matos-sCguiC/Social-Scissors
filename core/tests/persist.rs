//! Session snapshot and restore: decisions, person ids, cards and undo
//! survive a relaunch.

mod common;

use common::*;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use scissors_core::decisions::log::LogEntry;
use scissors_core::decisions::{
    Decision, DecisionId, DecisionLog, MemoryLogStore, MergeResolution,
};
use scissors_core::deck::cards::{card_ref, Card, CardRef};
use scissors_core::graph::Graph;
use scissors_core::model::DeviceId;
use scissors_core::model::NodeId;
use scissors_core::persist::{ReplayReport, RestoreError, SNAPSHOT_VERSION};
use scissors_core::tasks::queue::{ClaimOutcome, Precondition, PreconditionCheck};
use scissors_core::tasks::{Task, TaskId, TaskKind, TaskState};
use scissors_core::{DecideOutcome, Session};

/// The store as it would be on disk after these decisions.
fn store_of(s: &Session<MemoryLogStore>) -> MemoryLogStore {
    let entries = s
        .log()
        .entries()
        .iter()
        .map(|e| match e {
            LogEntry::Known(d) => serde_json::to_vec(&serde_json::json!({"v": 1, "d": d})).unwrap(),
            LogEntry::Unknown { raw, .. } => raw.clone(),
        })
        .collect();
    MemoryLogStore {
        entries,
        fail_next: false,
    }
}

fn restore_from(
    bytes: Option<&[u8]>,
    store: MemoryLogStore,
) -> Result<Session<MemoryLogStore>, RestoreError> {
    restore_reporting(bytes, store).map(|(s, _)| s)
}

fn restore_reporting(
    bytes: Option<&[u8]>,
    store: MemoryLogStore,
) -> Result<(Session<MemoryLogStore>, ReplayReport), RestoreError> {
    Session::restore(
        bytes,
        DecisionLog::open(store).unwrap(),
        DeviceId("iphone".into()),
        // A new launch draws fresh OS entropy for decision ids.
        Box::new(ChaCha8Rng::seed_from_u64(ID_SEED + 1)),
        COUNTRY.into(),
        BATCH_SEED,
    )
}

/// Snapshot, then relaunch on the same store.
fn relaunch(s: &Session<MemoryLogStore>) -> Session<MemoryLogStore> {
    let bytes = s.to_snapshot_bytes();
    restore_from(Some(&bytes), store_of(s)).unwrap()
}

fn pending_ids(s: &mut Session<MemoryLogStore>) -> Vec<TaskId> {
    s.queue()
        .tasks()
        .iter()
        .filter(|t| t.state == TaskState::Pending)
        .map(|t| t.id.clone())
        .collect()
}

fn pool_refs(s: &Session<MemoryLogStore>) -> Vec<scissors_core::deck::cards::CardRef> {
    s.pool(now()).cards.iter().map(card_ref).collect()
}

#[test]
fn graph_round_trips_through_json() {
    let mut s = demo_session();
    let m = merge_card(&mut s);
    s.decide(
        &m,
        scissors_core::decisions::Action::SamePerson(MergeResolution::SoftLink),
        now(),
    )
    .unwrap();
    assert!(
        soft_links_of(&s, &m) > 0,
        "fixture has a merge with a soft link"
    );
    let json = serde_json::to_vec(s.graph()).unwrap();
    let back: Graph = serde_json::from_slice(&json).unwrap();
    assert_eq!(&back, s.graph());
}

#[test]
fn restore_brings_back_graph_queue_and_cards() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut(), now()).unwrap();
    let snap = s.snapshot();
    assert_eq!(snap.version, SNAPSHOT_VERSION);
    assert_eq!(snap.applied_log_entries, s.log().len());

    let mut r = relaunch(&s);
    assert_eq!(r.graph(), s.graph());
    assert!(!pending_ids(&mut s).is_empty());
    assert_eq!(pending_ids(&mut r), pending_ids(&mut s));
    assert_eq!(pool_refs(&r), pool_refs(&s));
}

#[test]
fn undo_works_after_restore() {
    let mut s = demo_session();
    let m = merge_card(&mut s);
    s.decide(
        &m,
        scissors_core::decisions::Action::SamePerson(MergeResolution::SoftLink),
        now(),
    )
    .unwrap();
    let scissors_core::deck::cards::Card::Merge(mc) = &m else {
        unreachable!()
    };
    assert_eq!(
        mc.nodes
            .iter()
            .filter(|n| s.graph().node(n).is_some())
            .count(),
        1
    );

    let mut r = relaunch(&s);
    r.undo_last(now()).unwrap();
    assert_eq!(r.graph(), &demo_graph());
    assert_eq!(
        mc.nodes
            .iter()
            .filter(|n| r.graph().node(n).is_some())
            .count(),
        2
    );
}

#[test]
fn newer_snapshot_is_refused() {
    let s = demo_session();
    let mut v: serde_json::Value = serde_json::from_slice(&s.to_snapshot_bytes()).unwrap();
    v["version"] = serde_json::json!(2);
    let bytes = serde_json::to_vec(&v).unwrap();
    assert!(matches!(
        restore_from(Some(&bytes), MemoryLogStore::default()),
        Err(RestoreError::TooNew { found: 2 })
    ));
}

#[test]
fn garbage_snapshot_is_corrupt() {
    assert!(matches!(
        restore_from(Some(b"not json"), MemoryLogStore::default()),
        Err(RestoreError::Corrupt(_))
    ));
}

struct Pc(Precondition);
impl PreconditionCheck for Pc {
    fn check(&self, _: &Task) -> Precondition {
        self.0
    }
}

#[test]
fn restore_recovers_running_tasks() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut(), now()).unwrap();
    let dev = DeviceId("iphone".into());
    let plan = plan_after_backups(&mut s, &dev);
    let id = plan.background[0].clone();
    assert!(matches!(
        s.queue().tasks().iter().find(|t| t.id == id).unwrap().kind,
        TaskKind::DeleteContact { .. }
    ));
    assert_eq!(
        s.queue()
            .claim_and_check(&id, &dev, &Pc(Precondition::Ok))
            .unwrap(),
        ClaimOutcome::Run
    );

    let mut r = relaunch(&s);
    let state = r
        .queue()
        .tasks()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .state
        .clone();
    assert!(
        matches!(state, TaskState::RetryAt { attempt: 1, .. }),
        "got {state:?}"
    );
}

#[test]
fn first_launch_restore_is_empty() {
    let mut r = restore_from(None, MemoryLogStore::default()).unwrap();
    assert_eq!(r.graph(), &Graph::default());
    assert!(r.queue().tasks().is_empty());
    assert!(r.pool(now()).cards.is_empty());
}

#[test]
fn snapshot_survives_a_relaunch_unchanged() {
    let mut s = demo_session();
    let m = merge_card(&mut s);
    s.decide(
        &m,
        scissors_core::decisions::Action::SamePerson(MergeResolution::SoftLink),
        now(),
    )
    .unwrap();
    s.next_batch(now());
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut(), now()).unwrap();
    let before = s.snapshot();
    assert_eq!(before.undo.len(), 1);
    assert!(!before.history.last_used.is_empty());
    assert_eq!(relaunch(&s).snapshot(), before);
}

// --- Crash between the log write and the snapshot (§11.1, §11.4) ---

fn delete_tasks_for(s: &mut Session<MemoryLogStore>, record: &str) -> usize {
    s.queue()
        .tasks()
        .iter()
        .filter(|t| matches!(&t.kind, TaskKind::DeleteContact { record: r, .. } if r.0 == record))
        .count()
}

/// One decision logged and snapshotted, so the snapshot sits at log length 1.
fn session_with_one_snapshotted_decision() -> (Session<MemoryLogStore>, Vec<u8>) {
    let mut s = demo_session();
    let maya = card_named(&s, "Maya Chen");
    assert_eq!(
        s.decide(&maya, keep(), now()).unwrap(),
        DecideOutcome::Recorded { tasks: 1 }
    );
    let bytes = s.to_snapshot_bytes();
    assert_eq!(s.snapshot().applied_log_entries, 1);
    (s, bytes)
}

#[test]
fn decision_logged_but_not_snapshotted_is_applied_once() {
    let (mut s, old) = session_with_one_snapshotted_decision();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut(), now()).unwrap();
    assert_eq!(s.log().len(), 2);

    // The app died before writing a new snapshot.
    let (mut r, report) = restore_reporting(Some(&old), store_of(&s)).unwrap();
    assert_eq!(
        report,
        ReplayReport {
            applied: 1,
            skipped: 0,
            torn_tail: false
        }
    );
    assert_eq!(delete_tasks_for(&mut r, "contacts:greg"), 1);
    assert!(!pool_refs(&r).contains(&card_ref(&greg)));
    assert_eq!(r.applied_log_entries(), 2);
    assert_eq!(r.snapshot(), s.snapshot());

    // A second relaunch from the fresh snapshot replays nothing more.
    let bytes = r.to_snapshot_bytes();
    let (mut again, report) = restore_reporting(Some(&bytes), store_of(&r)).unwrap();
    assert_eq!(
        report,
        ReplayReport {
            applied: 0,
            skipped: 0,
            torn_tail: false
        }
    );
    assert_eq!(delete_tasks_for(&mut again, "contacts:greg"), 1);
}

#[test]
fn merge_logged_but_not_snapshotted_is_applied_once() {
    let (mut s, old) = session_with_one_snapshotted_decision();
    let m = merge_card(&mut s);
    s.decide(
        &m,
        scissors_core::decisions::Action::SamePerson(MergeResolution::SoftLink),
        now(),
    )
    .unwrap();

    let (mut r, report) = restore_reporting(Some(&old), store_of(&s)).unwrap();
    assert_eq!(
        report,
        ReplayReport {
            applied: 1,
            skipped: 0,
            torn_tail: false
        }
    );
    let Card::Merge(mc) = &m else { unreachable!() };
    assert_eq!(
        mc.nodes
            .iter()
            .filter(|n| r.graph().node(n).is_some())
            .count(),
        1
    );
    assert_eq!(soft_links_of(&r, &m), 1);
    assert_eq!(r.graph(), s.graph());
    assert_eq!(
        r.queue()
            .tasks()
            .iter()
            .filter(|t| matches!(t.kind, TaskKind::SoftLink { .. }))
            .count(),
        1
    );
    assert_eq!(r.snapshot(), s.snapshot());
    // The replay kept what Undo needs.
    r.undo_last(now()).unwrap();
    assert_eq!(r.graph(), &demo_graph());
}

#[test]
fn undo_logged_but_not_snapshotted_is_replayed() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut(), now()).unwrap();
    // The removal ran before the undo, so the undo needs a restore.
    let dev = DeviceId("iphone".into());
    let plan = plan_after_backups(&mut s, &dev);
    let id = plan.background[0].clone();
    assert_eq!(
        s.queue()
            .claim_and_check(&id, &dev, &Pc(Precondition::Ok))
            .unwrap(),
        ClaimOutcome::Run
    );
    s.queue().on_success(&id).unwrap();
    let old = s.to_snapshot_bytes();

    s.undo_last(now()).unwrap();
    assert_eq!(s.log().len(), 2);

    let (mut r, report) = restore_reporting(Some(&old), store_of(&s)).unwrap();
    assert_eq!(
        report,
        ReplayReport {
            applied: 1,
            skipped: 0,
            torn_tail: false
        }
    );
    // As if never decided ...
    assert_eq!(r.graph(), &demo_graph());
    assert!(pool_refs(&r).contains(&card_ref(&greg)));
    // ... plus the restore that compensates the finished removal.
    let restores: Vec<&Task> = r
        .queue()
        .tasks()
        .iter()
        .filter(|t| matches!(&t.kind, TaskKind::RestoreContact { record } if record.0 == "contacts:greg"))
        .collect();
    assert_eq!(restores.len(), 1);
    assert_eq!(restores[0].state, TaskState::Pending);
    assert_eq!(r.snapshot(), s.snapshot());
    assert!(matches!(
        r.undo_last(now()),
        Err(scissors_core::SessionError::NothingToUndo)
    ));
}

#[test]
fn replaying_a_decision_for_a_card_that_no_longer_resolves_is_skipped() {
    let (mut s, old) = session_with_one_snapshotted_decision();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut(), now()).unwrap();
    let mut store = store_of(&s);
    // A decision whose person is not in the graph, then one this build can't read.
    let ghost = Decision {
        id: DecisionId("ghost".into()),
        card: CardRef::Node(NodeId("node:gone".into())),
        action: cut(),
        at: now(),
        device: DeviceId("ipad".into()),
        undoes: None,
    };
    store
        .entries
        .push(serde_json::to_vec(&serde_json::json!({"v": 1, "d": ghost})).unwrap());
    store
        .entries
        .push(br#"{"v": 99, "d": {"from": "the future"}}"#.to_vec());

    let (mut r, report) = restore_reporting(Some(&old), store).unwrap();
    assert_eq!(
        report,
        ReplayReport {
            applied: 1,
            skipped: 2,
            torn_tail: false
        }
    );
    assert_eq!(r.applied_log_entries(), 4);
    assert_eq!(r.snapshot().applied_log_entries, 4);
    assert_eq!(delete_tasks_for(&mut r, "contacts:greg"), 1);
    assert_eq!(r.graph(), s.graph());
}

#[test]
fn log_behind_snapshot_is_refused() {
    let (s, _) = session_with_one_snapshotted_decision();
    let bytes = s.to_snapshot_bytes();
    assert!(matches!(
        restore_from(Some(&bytes), MemoryLogStore::default()),
        Err(RestoreError::LogBehindSnapshot {
            applied: 1,
            found: 0
        })
    ));
}

#[test]
fn removed_records_decisions_survive_a_relaunch() {
    use scissors_core::deck::cards::VerificationKind;
    use scissors_core::integrity::ReadScope;
    use scissors_core::model::{RecordId, Source};
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut_confirmed(), now()).unwrap();
    let gid = RecordId("contacts:greg".into());
    let back = s.graph().record(&gid).cloned().unwrap();
    let task = s
        .queue()
        .tasks()
        .iter()
        .find(|t| matches!(&t.kind, TaskKind::DeleteContact { record, .. } if *record == gid))
        .map(|t| t.id.clone())
        .unwrap();
    s.queue().mark_done(&task).unwrap();
    let src = Source::Contacts(phone_account());
    let contacts = |s: &Session<MemoryLogStore>| -> Vec<_> {
        s.graph()
            .all_records()
            .filter(|r| matches!(r.source, Source::Contacts(_)))
            .cloned()
            .collect()
    };
    let without = contacts(&s).into_iter().filter(|r| r.id != gid).collect();
    s.reconcile_source(&src, without, ReadScope::Full, now())
        .unwrap();
    assert!(s.graph().record(&gid).is_none());

    let mut r = relaunch(&s);
    assert_eq!(r.snapshot(), s.snapshot());
    let mut fresh = contacts(&r);
    fresh.push(back);
    assert_eq!(
        r.reconcile_source(&src, fresh, ReadScope::Full, now())
            .unwrap()
            .new_cards,
        1
    );
    assert!(r.pool(now()).cards.iter().any(|c| matches!(
        c,
        Card::Verification {
            kind: VerificationKind::Reappeared,
            ..
        }
    )));
}

#[test]
fn a_snapshot_without_removed_decisions_still_loads() {
    let s = demo_session();
    let mut json: serde_json::Value = serde_json::from_slice(&s.to_snapshot_bytes()).unwrap();
    let removed = json.as_object_mut().unwrap().remove("removed_decisions");
    assert!(removed.is_some(), "the field is written");
    let bytes = serde_json::to_vec(&json).unwrap();
    let r = restore_from(Some(&bytes), store_of(&s)).unwrap();
    assert_eq!(r.snapshot(), s.snapshot());
}

// ---- Task 6: review a mass disappearance one by one ----

fn mass_session() -> (Session<MemoryLogStore>, Card) {
    use scissors_core::deck::cards::VerificationKind;
    use scissors_core::integrity::Reconciliation;
    use scissors_core::model::{RecordId, Source};
    let mut s = demo_session();
    let mass = Card::Verification {
        kind: VerificationKind::MassDisappearance {
            source: Source::Contacts(phone_account()),
            count: 25,
        },
        records: (0..25)
            .map(|i| RecordId(format!("contacts:gone{i:02}")))
            .collect(),
        at: now(),
    };
    s.absorb(Reconciliation {
        added: vec![],
        updated: vec![],
        verified_cuts: vec![],
        cards: vec![mass.clone()],
        os_joined: vec![],
    })
    .unwrap();
    (s, mass)
}

fn open_verifications(s: &Session<MemoryLogStore>) -> Vec<Card> {
    s.pool(now())
        .cards
        .into_iter()
        .filter(|c| matches!(c, Card::Verification { .. }))
        .collect()
}

#[test]
fn review_one_by_one_survives_restore() {
    use scissors_core::decisions::Action;
    let (mut s, mass) = mass_session();
    let snap = s.to_snapshot_bytes();
    s.decide(&mass, Action::ReviewIndividually, now()).unwrap();
    // Crash before the next snapshot: the decision is only in the log.
    let mut r = restore_from(Some(&snap), store_of(&s)).unwrap();
    assert_eq!(open_verifications(&r).len(), 25);
    assert_eq!(open_verifications(&r), open_verifications(&s));
    // The expansion's undo info was rebuilt by the replay.
    r.undo_last(now()).unwrap();
    assert_eq!(open_verifications(&r), vec![mass]);
}

#[test]
fn undoing_the_expansion_is_refused_when_a_child_was_decided() {
    use scissors_core::decisions::{Action, Decision, DecisionId};
    use scissors_core::SessionError;
    let (mut s, mass) = mass_session();
    let snap = s.to_snapshot_bytes();
    s.decide(&mass, Action::ReviewIndividually, now()).unwrap();
    let child = open_verifications(&s).remove(0);
    // A decision on a child that sits earlier in the log than the expansion
    // (as a merged log from another device could order it).
    let early = Decision {
        id: DecisionId("early".into()),
        card: card_ref(&child),
        action: Action::LetGo,
        at: now(),
        device: DeviceId("ipad".into()),
        undoes: None,
    };
    let mut entries = store_of(&s);
    let early_bytes = serde_json::to_vec(&serde_json::json!({"v": 1, "d": early})).unwrap();
    entries.entries.insert(0, early_bytes);
    let mut r = restore_from(Some(&snap), entries).unwrap();
    let before = r.log().len();
    assert!(matches!(
        r.undo_last(now()),
        Err(SessionError::CannotUndoGraphChanged)
    ));
    assert_eq!(r.log().len(), before);
}

#[test]
fn a_torn_last_entry_is_reported_and_not_applied() {
    let (mut s, old) = session_with_one_snapshotted_decision();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut(), now()).unwrap();
    let mut store = store_of(&s);
    // The cut's append was cut short by a crash: half its bytes are there.
    let last = store.entries.pop().unwrap();
    store.entries.push(last[..last.len() / 2].to_vec());
    let (mut r, report) = restore_reporting(Some(&old), store).unwrap();
    assert!(report.torn_tail);
    assert_eq!(report.applied, 0);
    assert_eq!(r.applied_log_entries(), 1);
    assert_eq!(delete_tasks_for(&mut r, "contacts:greg"), 0);
    // The cut was never acknowledged: the card is open again.
    assert!(pool_refs(&r).contains(&card_ref(&greg)));
}

/// Without its snapshot the log's decisions can't be placed: node ids are
/// handed out again from scratch, so replaying would land old decisions on
/// new people. The restore refuses instead and leaves the log alone.
#[test]
fn a_missing_snapshot_with_a_non_empty_log_is_refused() {
    let (s, _) = session_with_one_snapshotted_decision();
    let store = store_of(&s);
    match restore_reporting(None, store.clone()) {
        Err(RestoreError::SnapshotMissing { log_entries: 1 }) => {}
        other => panic!("expected SnapshotMissing, got {:?}", other.map(|(_, r)| r)),
    }
    // A log holding only a torn tail is empty once it is discarded.
    let torn = MemoryLogStore {
        entries: vec![b"{\"v\":1,\"d\":{".to_vec()],
        fail_next: false,
    };
    let (_, report) = restore_reporting(None, torn).unwrap();
    assert!(report.torn_tail);
}

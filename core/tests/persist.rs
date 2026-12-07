//! Session snapshot and restore: decisions, person ids, cards and undo
//! survive a relaunch.

mod common;

use common::*;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use scissors_core::decisions::log::LogEntry;
use scissors_core::decisions::{DecisionLog, MemoryLogStore, MergeResolution};
use scissors_core::deck::cards::card_ref;
use scissors_core::graph::Graph;
use scissors_core::model::DeviceId;
use scissors_core::persist::{RestoreError, SNAPSHOT_VERSION};
use scissors_core::tasks::queue::{ClaimOutcome, Precondition, PreconditionCheck};
use scissors_core::tasks::{Task, TaskId, TaskKind, TaskState};
use scissors_core::Session;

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
    let plan = s.queue().start_processing(&dev);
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

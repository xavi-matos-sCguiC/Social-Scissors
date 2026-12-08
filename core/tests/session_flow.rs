mod common;

use common::*;
use scissors_core::decisions::{Action, MergeResolution};
use scissors_core::deck::cards::{Card, CardKind, VerificationKind};
use scissors_core::integrity::Reconciliation;
use scissors_core::model::{FrequencyAnswer, RecordId};
use scissors_core::tasks::{TaskKind, TaskState};
use scissors_core::{DecideOutcome, SessionError};

use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use scissors_core::decisions::{Decision, DecisionId, MemoryLogStore};
use scissors_core::deck::cards::card_ref;
use scissors_core::model::DeviceId;

#[test]
fn batch_decide_process_undo() {
    let mut s = demo_session();
    let b = s.next_batch(now());
    assert_eq!(b.cards.len(), 10);
    let target = b
        .cards
        .iter()
        .find(|c| kind(c) == CardKind::Stale)
        .unwrap()
        .clone();
    assert!(matches!(
        s.decide(&target, cut(), now()).unwrap(),
        DecideOutcome::Recorded { .. }
    ));
    assert!(s.queue().pending_count() > 0);
    s.undo_last(now()).unwrap();
    assert_eq!(s.queue().pending_count(), 0);
}

#[test]
fn guard_blocks_until_confirmed() {
    let mut s = demo_session();
    let fresh = fresh_card(&mut s);
    assert!(matches!(
        s.decide(&fresh, cut(), now()).unwrap(),
        DecideOutcome::NeedsConfirmation(_)
    ));
    assert!(matches!(
        s.decide(&fresh, cut_confirmed(), now()).unwrap(),
        DecideOutcome::Recorded { .. }
    ));
}

#[test]
fn unclear_requires_answer_first() {
    let mut s = demo_session();
    let u = unclear_card(&mut s);
    assert!(matches!(
        s.decide(&u, keep(), now()).unwrap(),
        DecideOutcome::NeedsAnswerFirst
    ));
    s.decide(&u, answer(FrequencyAnswer::Rarely), now())
        .unwrap();
    assert!(matches!(
        s.decide(&u, keep(), now()).unwrap(),
        DecideOutcome::Recorded { .. }
    ));
}

#[test]
fn store_failure_records_nothing() {
    let mut s = demo_session_failing_store();
    let c = card_named(&s, "Greg Hollis");
    assert!(matches!(
        s.decide(&c, keep_confirmed(), now()),
        Err(SessionError::Log(_))
    ));
    assert_eq!(s.queue().pending_count(), 0);
}

#[test]
fn soft_link_is_persisted_in_graph() {
    let mut s = demo_session();
    let m = merge_card(&mut s);
    s.decide(&m, Action::SamePerson(MergeResolution::SoftLink), now())
        .unwrap();
    assert_eq!(soft_links_of(&s, &m), 1);
}

// ---- Beyond the brief's five: rulings R5, R9/R10/R14, returning cards. ----

#[test]
fn guard_writes_nothing_to_the_log() {
    let mut s = demo_session();
    let fresh = fresh_card(&mut s);
    s.decide(&fresh, cut(), now()).unwrap();
    assert!(s.log().decisions().is_empty());
    assert_eq!(s.queue().pending_count(), 0);
}

#[test]
fn store_failure_leaves_graph_and_log_untouched() {
    let mut s = demo_session_failing_store();
    let before = s.graph().clone();
    let m = merge_card(&mut s);
    let r = s.decide(&m, Action::SamePerson(MergeResolution::SoftLink), now());
    assert!(matches!(r, Err(SessionError::Log(_))));
    assert_eq!(s.graph(), &before);
    assert!(s.log().decisions().is_empty());
}

#[test]
fn undo_restores_merged_graph_exactly() {
    let mut s = demo_session();
    let before = s.graph().clone();
    let m = merge_card(&mut s);
    s.decide(&m, Action::SamePerson(MergeResolution::SoftLink), now())
        .unwrap();
    assert_ne!(s.graph(), &before);
    s.undo_last(now()).unwrap();
    assert_eq!(s.graph(), &before);
    let decisions = s.log().decisions();
    let last = decisions.last().unwrap();
    assert!(last.undoes.is_some());
    assert_eq!(last.action, Action::SamePerson(MergeResolution::SoftLink));
}

#[test]
fn undo_restores_answer() {
    let mut s = demo_session();
    let u = unclear_card(&mut s);
    s.decide(&u, answer(FrequencyAnswer::Rarely), now())
        .unwrap();
    let Card::Node { node, .. } = &u else {
        unreachable!()
    };
    assert!(s.graph().node(node).unwrap().answer.is_some());
    s.undo_last(now()).unwrap();
    assert!(s.graph().node(node).unwrap().answer.is_none());
}

#[test]
fn nothing_to_undo() {
    let mut s = demo_session();
    assert!(matches!(
        s.undo_last(now()),
        Err(SessionError::NothingToUndo)
    ));
    let c = card_named(&s, "Greg Hollis");
    s.decide(&c, cut(), now()).unwrap();
    s.undo_last(now()).unwrap();
    assert!(matches!(
        s.undo_last(now()),
        Err(SessionError::NothingToUndo)
    ));
}

#[test]
fn unknown_card_is_rejected() {
    let mut s = demo_session();
    let c = Card::Node {
        node: scissors_core::model::NodeId("nope".into()),
        kind: CardKind::Stale,
    };
    assert!(matches!(
        s.decide(&c, cut(), now()),
        Err(SessionError::UnknownCard)
    ));
}

#[test]
fn decided_cards_leave_the_pool_and_later_returns() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    let tom = card_named(&s, "Tom Becker");
    s.decide(&greg, cut(), now()).unwrap();
    s.decide(&tom, Action::Later, now()).unwrap();
    assert!(s.is_returning(&tom));
    assert!(!s.is_returning(&greg));
    // Only 10 eligible cards remain (Greg is decided), so the batch holds all of them.
    let b = s.next_batch(now());
    assert!(!b.cards.contains(&greg));
    assert!(b.cards.contains(&tom));
}

#[test]
fn merge_pair_nodes_are_held_out_of_node_cards() {
    let mut s = demo_session();
    let rosa = node_named(&s, "Rosa Díaz");
    let b = s.next_batch(now());
    assert!(!b
        .cards
        .iter()
        .any(|c| matches!(c, Card::Node { node, .. } if *node == rosa)));
}

#[test]
fn pool_holds_records_for_every_card_node() {
    let s = demo_session();
    let p = s.pool(now());
    assert_eq!(p.cards.len(), 13); // 12 node cards (merge pair included) + 1 merge card
    for c in &p.cards {
        let nodes = match c {
            Card::Node { node, .. } => vec![node.clone()],
            Card::Merge(m) => m.nodes.clone(),
            Card::Verification { .. } => vec![],
        };
        for n in nodes {
            assert_eq!(
                p.held_records.get(&n),
                Some(&s.graph().node(&n).unwrap().records)
            );
        }
    }
}

#[test]
fn returning_cards_go_to_the_end_of_the_pool() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, Action::Check, now()).unwrap();
    let p = s.pool(now());
    assert_eq!(p.cards.last(), Some(&greg));
    assert!(s.is_returning(&greg));
}

#[test]
fn different_people_dismisses_the_suggestion() {
    let mut s = demo_session();
    let m = merge_card(&mut s);
    let before = s.graph().clone();
    s.decide(&m, Action::DifferentPeople, now()).unwrap();
    assert_eq!(s.graph(), &before);
    let b = s.next_batch(now());
    assert!(!b.cards.iter().any(|c| matches!(c, Card::Merge(_))));
}

#[test]
fn absorb_marks_verified_cuts_done_and_removes_them() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut_confirmed(), now()).unwrap();
    let gid = RecordId("contacts:greg".into());
    assert!(s.queue().tasks().iter().any(|t| matches!(
        &t.kind,
        TaskKind::DeleteContact { record, .. } if *record == gid
    ) && t.state == TaskState::Pending));
    s.absorb(Reconciliation {
        added: vec![],
        updated: vec![],
        verified_cuts: vec![gid.clone()],
        cards: vec![],
        os_joined: vec![],
    })
    .unwrap();
    assert!(s.graph().record(&gid).is_none());
    assert_eq!(s.queue().pending_count(), 0);
    // The delete is done; its backup never ran and is no longer needed.
    for t in s.queue().tasks() {
        let want = match t.kind {
            TaskKind::Backup { .. } => TaskState::Cancelled,
            _ => TaskState::Done,
        };
        assert_eq!(t.state, want, "{:?}", t.kind);
    }
}

#[test]
fn absorb_adds_updates_and_stores_verification_cards() {
    let mut s = demo_session();
    let mut new = person(
        "contacts:new",
        scissors_core::model::Source::Contacts(phone_account()),
        Some("Nora Quinn"),
    );
    new.last_interaction = Some(days_ago(900));
    let old = s
        .graph()
        .record(&RecordId("contacts:sam".into()))
        .unwrap()
        .clone();
    let mut upd = old.clone();
    upd.version = 2;
    upd.display_name = Some("Samuel Ortiz".into());
    let v = Card::Verification {
        kind: VerificationKind::Disappeared {
            decided_keep_at: None,
        },
        records: vec![RecordId("contacts:maya".into())],
        at: now(),
    };
    s.absorb(Reconciliation {
        added: vec![new.clone()],
        updated: vec![(old, upd.clone())],
        verified_cuts: vec![],
        cards: vec![v.clone()],
        os_joined: vec![],
    })
    .unwrap();
    assert_eq!(s.graph().record(&new.id), Some(&new));
    assert_eq!(s.graph().record(&upd.id), Some(&upd));
    assert!(s.pool(now()).cards.contains(&v));
}

#[test]
fn let_go_removes_records_and_undo_brings_them_back() {
    let mut s = demo_session();
    let maya = RecordId("contacts:maya".into());
    let v = Card::Verification {
        kind: VerificationKind::Disappeared {
            decided_keep_at: None,
        },
        records: vec![maya.clone()],
        at: now(),
    };
    s.absorb(Reconciliation {
        added: vec![],
        updated: vec![],
        verified_cuts: vec![],
        cards: vec![v.clone()],
        os_joined: vec![],
    })
    .unwrap();
    let before = s.graph().clone();
    s.decide(&v, Action::LetGo, now()).unwrap();
    assert!(s.graph().record(&maya).is_none());
    assert!(!s.pool(now()).cards.contains(&v));
    s.undo_last(now()).unwrap();
    assert_eq!(s.graph(), &before);
}

#[test]
fn mistakes_suggest_a_break_and_keep_going_resets() {
    let mut s = demo_session();
    let fresh = fresh_card(&mut s);
    let DecideOutcome::NeedsConfirmation(g) = s.decide(&fresh, cut(), now()).unwrap() else {
        panic!("expected a guard")
    };
    assert!(s.mistake(&g).is_none());
    s.keep_going();
    assert!(s.mistake(&g).is_none());
    assert!(s.mistake(&g).is_some());
}

#[test]
fn labels_come_from_the_deck() {
    let s = demo_session();
    let c = card_named(&s, "Greg Hollis");
    assert_eq!(s.labels(&c).left, "Cut");
}

// ---- Fix round 1 ----

#[test]
fn undo_after_reopen_is_refused() {
    // A SamePerson decision from an earlier launch: its graph snapshot is gone.
    let probe = demo_session();
    let m = merge_card(&mut { probe });
    let d = Decision {
        id: DecisionId("earlier".into()),
        card: card_ref(&m),
        action: Action::SamePerson(MergeResolution::SoftLink),
        at: now(),
        device: DeviceId("iphone".into()),
        undoes: None,
    };
    let store = MemoryLogStore {
        entries: vec![serde_json::to_vec(&serde_json::json!({"v": 1, "d": d})).unwrap()],
        fail_next: false,
    };
    let mut s = demo_session_with(store);
    let before = s.graph().clone();
    assert!(matches!(
        s.undo_last(now()),
        Err(SessionError::CannotUndoAfterRestart)
    ));
    assert_eq!(s.log().decisions().len(), 1);
    assert_eq!(s.graph(), &before);
}

#[test]
fn undo_after_reopen_still_works_without_graph_effect() {
    let probe = demo_session();
    let greg = card_named(&probe, "Greg Hollis");
    let d = Decision {
        id: DecisionId("earlier".into()),
        card: card_ref(&greg),
        action: cut(),
        at: now(),
        device: DeviceId("iphone".into()),
        undoes: None,
    };
    let store = MemoryLogStore {
        entries: vec![serde_json::to_vec(&serde_json::json!({"v": 1, "d": d})).unwrap()],
        fail_next: false,
    };
    let mut s = demo_session_with(store);
    s.undo_last(now()).unwrap();
    assert_eq!(s.log().decisions().len(), 2);
}

#[test]
fn decision_ids_come_from_the_id_source_not_the_batch_seed() {
    let mut a = demo_session_with_ids(
        MemoryLogStore::default(),
        Box::new(ChaCha8Rng::seed_from_u64(7)),
    );
    let mut b = demo_session_with_ids(
        MemoryLogStore::default(),
        Box::new(ChaCha8Rng::seed_from_u64(8)),
    );
    // Same batch seed: identical batches.
    assert_eq!(a.next_batch(now()), b.next_batch(now()));
    let c = card_named(&a, "Greg Hollis");
    a.decide(&c, cut(), now()).unwrap();
    b.decide(&c, cut(), now()).unwrap();
    let expected = DecisionId::new_id(&mut ChaCha8Rng::seed_from_u64(7));
    assert_eq!(a.log().decisions()[0].id, expected);
    assert_ne!(a.log().decisions()[0].id, b.log().decisions()[0].id);
}

// ---- Final-review fixes ----

#[test]
fn cut_after_this_week_answer_is_guarded_on_the_same_card() {
    let mut s = demo_session();
    let u = unclear_card(&mut s);
    s.decide(&u, answer(FrequencyAnswer::ThisWeek), now())
        .unwrap();
    // The app still holds the card it showed, with its old Unclear kind.
    assert!(matches!(
        s.decide(&u, cut(), now()).unwrap(),
        DecideOutcome::NeedsConfirmation(scissors_core::guards::Guard::CutFamiliar { .. })
    ));
    assert_eq!(s.log().decisions().len(), 1);
}

#[test]
fn guards_use_the_graph_not_the_card_kind() {
    let mut s = demo_session();
    let maya = node_named(&s, "Maya Chen");
    let as_bot = Card::Node {
        node: maya,
        kind: CardKind::Bot,
    };
    assert!(matches!(
        s.decide(&as_bot, cut(), now()).unwrap(),
        DecideOutcome::NeedsConfirmation(scissors_core::guards::Guard::CutFamiliar { .. })
    ));
    let bot = node_named(&s, "crypto_gains_4u");
    let as_stale = Card::Node {
        node: bot,
        kind: CardKind::Stale,
    };
    assert!(matches!(
        s.decide(&as_stale, keep(), now()).unwrap(),
        DecideOutcome::NeedsConfirmation(scissors_core::guards::Guard::KeepBot { .. })
    ));
    // An unclear node passed as Stale still needs its answer first.
    let sam = node_named(&s, "Sam Ortiz");
    let as_stale = Card::Node {
        node: sam,
        kind: CardKind::Stale,
    };
    assert_eq!(
        s.decide(&as_stale, cut(), now()).unwrap(),
        DecideOutcome::NeedsAnswerFirst
    );
    assert!(s.log().decisions().is_empty());
}

struct Pc(scissors_core::tasks::queue::Precondition);
impl scissors_core::tasks::queue::PreconditionCheck for Pc {
    fn check(&self, _: &scissors_core::tasks::Task) -> scissors_core::tasks::queue::Precondition {
        self.0
    }
}

/// Cut Greg, start processing, claim his delete (now Running), then undo.
fn cut_greg_undo_while_running() -> (
    scissors_core::Session<MemoryLogStore>,
    scissors_core::tasks::TaskId,
) {
    use scissors_core::tasks::queue::{ClaimOutcome, Precondition};
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut(), now()).unwrap();
    let dev = DeviceId("iphone".into());
    let plan = plan_after_backups(&mut s, &dev);
    assert_eq!(plan.background.len(), 1);
    let id = plan.background[0].clone();
    assert_eq!(
        s.queue()
            .claim_and_check(&id, &dev, &Pc(Precondition::Ok))
            .unwrap(),
        ClaimOutcome::Run
    );
    s.undo_last(now()).unwrap();
    (s, id)
}

#[test]
fn undo_while_delete_runs_then_success_restores_the_contact() {
    let (mut s, id) = cut_greg_undo_while_running();
    s.queue().on_success(&id).unwrap();
    let gid = RecordId("contacts:greg".into());
    assert!(s.queue().tasks().iter().any(|t| matches!(
        &t.kind,
        TaskKind::RestoreContact { record } if *record == gid
    ) && t.state == TaskState::Pending));
    assert_eq!(s.queue().pending_count(), 1);
}

#[test]
fn undo_while_delete_runs_then_unknown_outcome_is_not_reoffered() {
    use scissors_core::tasks::queue::{ClaimOutcome, Precondition};
    use scissors_core::tasks::TaskError;
    let (mut s, id) = cut_greg_undo_while_running();
    s.queue()
        .on_error(&id, TaskError::UnknownOutcome, now(), 0.0)
        .unwrap();
    let dev = DeviceId("iphone".into());
    let plan = s.queue().start_processing(&dev);
    assert!(!plan.background.contains(&id));
    assert!(s
        .queue()
        .due_retries(scissors_core::time::Timestamp(i64::MAX))
        .is_empty());
    // The re-check finds Greg still there: the delete never happened.
    let out = s
        .queue()
        .claim_and_check(&id, &dev, &Pc(Precondition::Ok))
        .unwrap();
    assert_eq!(out, ClaimOutcome::Undone);
    assert_eq!(s.queue().pending_count(), 0);
}

fn disappeared(rec: &str, at: scissors_core::time::Timestamp) -> Card {
    Card::Verification {
        kind: VerificationKind::Disappeared {
            decided_keep_at: None,
        },
        records: vec![RecordId(rec.into())],
        at,
    }
}
fn cards_only(cards: Vec<Card>) -> Reconciliation {
    Reconciliation {
        added: vec![],
        updated: vec![],
        verified_cuts: vec![],
        cards,
        os_joined: vec![],
    }
}
fn verification_cards(s: &scissors_core::Session<MemoryLogStore>) -> Vec<Card> {
    s.pool(now())
        .cards
        .into_iter()
        .filter(|c| matches!(c, Card::Verification { .. }))
        .collect()
}

#[test]
fn second_disappearance_after_restore_is_a_new_card() {
    use scissors_core::tasks::queue::Precondition;
    let mut s = demo_session();
    let first = disappeared("contacts:maya", now());
    s.absorb(cards_only(vec![first.clone()])).unwrap();
    s.decide(&first, Action::Restore, now()).unwrap();
    let dev = DeviceId("iphone".into());
    for id in s.queue().start_processing(&dev).background {
        s.queue()
            .claim_and_check(&id, &dev, &Pc(Precondition::Ok))
            .unwrap();
        s.queue().on_success(&id).unwrap();
    }
    assert!(verification_cards(&s).is_empty());
    // Maya disappears again a week later: that is a new occurrence (§6.7).
    let second = disappeared("contacts:maya", now().plus_secs(7 * DAY));
    s.absorb(cards_only(vec![second.clone()])).unwrap();
    assert_eq!(verification_cards(&s), vec![second]);
}

#[test]
fn a_repeated_report_of_an_open_disappearance_is_one_card() {
    let mut s = demo_session();
    let first = disappeared("contacts:maya", now());
    s.absorb(cards_only(vec![first.clone()])).unwrap();
    s.absorb(cards_only(vec![disappeared(
        "contacts:maya",
        now().plus_secs(DAY),
    )]))
    .unwrap();
    assert_eq!(verification_cards(&s), vec![first.clone()]);
    // Still one card while its restore has not run yet.
    s.decide(&first, Action::Restore, now()).unwrap();
    s.absorb(cards_only(vec![disappeared(
        "contacts:maya",
        now().plus_secs(2 * DAY),
    )]))
    .unwrap();
    assert!(verification_cards(&s).is_empty());
}

#[test]
fn absorb_os_joined_merges_nodes() {
    let mut s = demo_session();
    let sam = RecordId("contacts:sam".into());
    let nameless = RecordId("contacts:nameless".into());
    assert_ne!(s.graph().node_of(&sam), s.graph().node_of(&nameless));
    s.absorb(Reconciliation {
        added: vec![],
        updated: vec![],
        verified_cuts: vec![],
        cards: vec![],
        os_joined: vec![vec![
            sam.clone(),
            nameless.clone(),
            RecordId("contacts:unknown".into()),
        ]],
    })
    .unwrap();
    let n = s.graph().node_of(&sam).unwrap().clone();
    assert_eq!(s.graph().node_of(&nameless), Some(&n));
    assert_eq!(s.graph().records_of(&n).len(), 2);
}

/// Every record a node lists maps back to it, and every mapped record is listed.
fn assert_graph_consistent(s: &scissors_core::Session<MemoryLogStore>) {
    let g = s.graph();
    for n in g.nodes() {
        for r in &n.records {
            assert_eq!(g.node_of(r), Some(&n.id), "{r:?} listed by {:?}", n.id);
        }
    }
    for r in g.all_records() {
        if let Some(n) = g.node_of(&r.id) {
            let listed = g.node(n).is_some_and(|n| n.records.contains(&r.id));
            assert!(listed, "{:?} indexed to {n:?} but not listed", r.id);
        }
    }
}

fn os_join(a: &str, b: &str) -> Reconciliation {
    Reconciliation {
        added: vec![],
        updated: vec![],
        verified_cuts: vec![],
        cards: vec![],
        os_joined: vec![vec![RecordId(a.into()), RecordId(b.into())]],
    }
}

#[test]
fn undo_answer_after_os_join_keeps_the_joined_record() {
    let mut s = demo_session();
    let u = unclear_card(&mut s);
    s.decide(&u, answer(FrequencyAnswer::Rarely), now())
        .unwrap();
    s.absorb(os_join("contacts:sam", "contacts:nameless"))
        .unwrap();
    s.undo_last(now()).unwrap();
    assert_graph_consistent(&s);
    let sam = s
        .graph()
        .node_of(&RecordId("contacts:sam".into()))
        .unwrap()
        .clone();
    let node = s.graph().node(&sam).unwrap();
    assert_eq!(node.records.len(), 2);
    assert!(node.answer.is_none());
}

#[test]
fn undo_merge_after_graph_change_is_refused() {
    let mut s = demo_session();
    let m = merge_card(&mut s);
    s.decide(&m, Action::SamePerson(MergeResolution::SoftLink), now())
        .unwrap();
    s.absorb(os_join("contacts:sam", "contacts:nameless"))
        .unwrap();
    let before = s.graph().clone();
    assert!(matches!(
        s.undo_last(now()),
        Err(SessionError::CannotUndoGraphChanged)
    ));
    assert_eq!(s.log().decisions().len(), 1);
    assert_eq!(s.graph(), &before);
}

#[test]
fn undo_let_go_after_graph_change_is_refused() {
    let mut s = demo_session();
    let v = disappeared("contacts:maya", now());
    s.absorb(cards_only(vec![v.clone()])).unwrap();
    s.decide(&v, Action::LetGo, now()).unwrap();
    // The record is re-read again before the undo.
    let maya = person(
        "contacts:maya",
        scissors_core::model::Source::Contacts(phone_account()),
        Some("Maya Chen"),
    );
    s.absorb(Reconciliation {
        added: vec![maya],
        updated: vec![],
        verified_cuts: vec![],
        cards: vec![],
        os_joined: vec![],
    })
    .unwrap();
    let before = s.graph().clone();
    assert!(matches!(
        s.undo_last(now()),
        Err(SessionError::CannotUndoGraphChanged)
    ));
    assert_eq!(s.graph(), &before);
    assert_graph_consistent(&s);
}

#[test]
fn undo_merge_still_works_when_only_cards_arrived() {
    let mut s = demo_session();
    let before = s.graph().clone();
    let m = merge_card(&mut s);
    s.decide(&m, Action::SamePerson(MergeResolution::SoftLink), now())
        .unwrap();
    s.absorb(cards_only(vec![disappeared("contacts:maya", now())]))
        .unwrap();
    s.undo_last(now()).unwrap();
    assert_eq!(s.graph(), &before);
}

fn combine(chosen: &[&str], keep_in: scissors_core::model::AccountRef) -> Action {
    Action::SamePerson(MergeResolution::Combine {
        chosen: chosen.iter().map(|r| RecordId((*r).into())).collect(),
        keep_in,
    })
}
fn google_account() -> scissors_core::model::AccountRef {
    scissors_core::model::AccountRef {
        id: "google".into(),
        display: "Google (personal)".into(),
        read_only: false,
        also_in: String::new(),
    }
}
/// Rejects the decision with the given reason and leaves everything untouched.
fn assert_rejected(
    s: &mut scissors_core::Session<MemoryLogStore>,
    c: &Card,
    a: Action,
    why: scissors_core::session::InvalidDecision,
) {
    let graph = s.graph().clone();
    let logged = s.log().decisions().len();
    let tasks = s.queue().tasks().len();
    match s.decide(c, a.clone(), now()) {
        Err(SessionError::InvalidDecision(w)) => assert_eq!(w, why, "{a:?}"),
        other => panic!("{a:?} on {c:?}: expected rejection, got {other:?}"),
    }
    assert_eq!(s.graph(), &graph);
    assert_eq!(s.log().decisions().len(), logged);
    assert_eq!(s.queue().tasks().len(), tasks);
}

#[test]
fn combine_is_validated_before_anything_is_written() {
    use scissors_core::session::InvalidDecision as I;
    let mut s = demo_session();
    add_rosa_copy(&mut s, "contacts:rosa-google", google_account());
    let m = merge_card(&mut s);
    assert_rejected(
        &mut s,
        &m,
        combine(&["contacts:rosa"], phone_account()),
        I::CombineNeedsTwo,
    );
    assert_rejected(
        &mut s,
        &m,
        combine(&["contacts:rosa", "contacts:rosa"], phone_account()),
        I::CombineNeedsTwo,
    );
    assert_rejected(
        &mut s,
        &m,
        combine(
            &["contacts:rosa", "contacts:rosa-google", "contacts:rosa"],
            phone_account(),
        ),
        I::CombineDuplicate(RecordId("contacts:rosa".into())),
    );
    assert_rejected(
        &mut s,
        &m,
        combine(&["contacts:rosa", "contacts:greg"], phone_account()),
        I::CombineRecordNotOnCard(RecordId("contacts:greg".into())),
    );
    // A network account can't be combined into an address book.
    assert_rejected(
        &mut s,
        &m,
        combine(&["contacts:rosa", "whatsapp:rosa"], phone_account()),
        I::CombineNotAContact(RecordId("whatsapp:rosa".into())),
    );
    let exchange = scissors_core::model::AccountRef {
        id: "exchange".into(),
        display: "Exchange (work)".into(),
        read_only: false,
        also_in: String::new(),
    };
    assert_rejected(
        &mut s,
        &m,
        combine(&["contacts:rosa", "contacts:rosa-google"], exchange),
        I::CombineKeepInNotChosen,
    );
    // A valid combine is still recorded.
    assert!(matches!(
        s.decide(
            &m,
            combine(&["contacts:rosa", "contacts:rosa-google"], phone_account()),
            now()
        )
        .unwrap(),
        DecideOutcome::Recorded { .. }
    ));
}

/// Adds another copy of Rosa (same number) in the given account.
fn add_rosa_copy(
    s: &mut scissors_core::Session<MemoryLogStore>,
    id: &str,
    acct: scissors_core::model::AccountRef,
) {
    let mut r = person(
        id,
        scissors_core::model::Source::Contacts(acct),
        Some("Rosa Diaz"),
    );
    r.phones = vec!["+1 555 010 7781".into()];
    s.absorb(Reconciliation {
        added: vec![r],
        updated: vec![],
        verified_cuts: vec![],
        cards: vec![],
        os_joined: vec![],
    })
    .unwrap();
}

#[test]
fn merging_someone_already_decided_on_is_rejected() {
    use scissors_core::session::InvalidDecision as I;
    let mut s = demo_session();
    add_rosa_copy(&mut s, "contacts:rosa-google", google_account());
    // The app still holds the merge card when Rosa's own card is cut.
    let m = merge_card(&mut s);
    let rosa = card_named(&s, "Rosa Díaz");
    let Card::Node { node, .. } = rosa.clone() else {
        unreachable!()
    };
    s.decide(&rosa, answer(FrequencyAnswer::Rarely), now())
        .unwrap();
    assert!(matches!(
        s.decide(&rosa, cut_confirmed(), now()).unwrap(),
        DecideOutcome::Recorded { .. }
    ));
    for a in [
        Action::SamePerson(MergeResolution::SoftLink),
        Action::SamePerson(MergeResolution::PlatformLink),
        combine(&["contacts:rosa", "contacts:rosa-google"], phone_account()),
    ] {
        assert_rejected(&mut s, &m, a, I::MergeIncludesDecided(node.clone()));
    }
}

#[test]
fn combine_with_a_read_only_copy_is_rejected() {
    use scissors_core::session::InvalidDecision as I;
    let mut s = demo_session();
    let work = scissors_core::model::AccountRef {
        id: "exchange".into(),
        display: "Exchange (work)".into(),
        read_only: true,
        also_in: String::new(),
    };
    let mut ro = person(
        "contacts:rosa-work",
        scissors_core::model::Source::Contacts(work.clone()),
        Some("Rosa Diaz"),
    );
    ro.phones = vec!["+1 555 010 7781".into()];
    s.absorb(Reconciliation {
        added: vec![ro],
        updated: vec![],
        verified_cuts: vec![],
        cards: vec![],
        os_joined: vec![],
    })
    .unwrap();
    add_rosa_copy(&mut s, "contacts:rosa-google", google_account());
    let m = merge_card(&mut s);
    let Card::Merge(sug) = &m else { unreachable!() };
    assert_eq!(sug.nodes.len(), 4);
    assert_rejected(
        &mut s,
        &m,
        combine(&["contacts:rosa", "contacts:rosa-work"], phone_account()),
        I::CombineReadOnly(RecordId("contacts:rosa-work".into())),
    );
    // §6.8: with a read-only copy on the card, only "Keep both copies" is offered.
    assert_rejected(
        &mut s,
        &m,
        combine(&["contacts:rosa", "contacts:rosa-google"], phone_account()),
        I::CombineReadOnly(RecordId("contacts:rosa-work".into())),
    );
    assert!(matches!(
        s.decide(&m, Action::SamePerson(MergeResolution::SoftLink), now())
            .unwrap(),
        DecideOutcome::Recorded { .. }
    ));
}

#[test]
fn actions_must_fit_the_card_kind() {
    use scissors_core::session::InvalidDecision as I;
    let mut s = demo_session();
    let m = merge_card(&mut s);
    let greg = card_named(&s, "Greg Hollis");
    let gone = disappeared("contacts:maya", now());
    let back = Card::Verification {
        kind: VerificationKind::Reappeared,
        records: vec![RecordId("contacts:tom".into())],
        at: now(),
    };
    let conflict = Card::Verification {
        kind: VerificationKind::ConflictingEdit,
        records: vec![RecordId("contacts:sam".into())],
        at: now(),
    };
    s.absorb(cards_only(vec![
        gone.clone(),
        back.clone(),
        conflict.clone(),
    ]))
    .unwrap();
    let bad: Vec<(&Card, Action)> = vec![
        (&m, cut_confirmed()),
        (&m, keep_confirmed()),
        (&m, Action::Restore),
        (&m, answer(FrequencyAnswer::Never)),
        (&greg, Action::SamePerson(MergeResolution::SoftLink)),
        (&greg, Action::DifferentPeople),
        (&greg, Action::Restore),
        (&greg, Action::LetGo),
        (&greg, Action::KeepBoth),
        (&gone, cut_confirmed()),
        (&gone, keep_confirmed()),
        (&gone, Action::DifferentPeople),
        (&gone, Action::KeepBoth),
        (&back, Action::Restore),
        (&back, Action::LetGo),
        (&back, Action::SamePerson(MergeResolution::SoftLink)),
        (&conflict, cut_confirmed()),
        (&conflict, Action::Restore),
    ];
    for (c, a) in bad {
        assert_rejected(&mut s, c, a, I::ActionNotForCard);
    }
    assert_rejected(
        &mut s,
        &conflict,
        Action::KeepOneVersion(RecordId("contacts:greg".into())),
        I::VersionNotOnCard(RecordId("contacts:greg".into())),
    );
    // Each card kind's own actions still go through.
    for (c, a) in [
        (&gone, Action::Restore),
        (&back, cut_confirmed()),
        (&conflict, Action::KeepBoth),
        (&m, Action::Check),
        (&greg, Action::Later),
    ] {
        assert!(
            matches!(
                s.decide(c, a.clone(), now()),
                Ok(DecideOutcome::Recorded { .. })
            ),
            "{a:?}"
        );
    }
}

/// Gives Greg's contact an email and brings in an Instagram account with it.
fn greg_on_instagram() -> Reconciliation {
    let old = person(
        "contacts:greg",
        scissors_core::model::Source::Contacts(phone_account()),
        Some("Greg Hollis"),
    );
    let mut upd = old.clone();
    upd.version = 2;
    upd.emails = vec!["greg@hollis.example".into()];
    upd.last_interaction = Some(days_ago(800));
    let mut ig = person(
        "instagram:greg",
        scissors_core::model::Source::Network(scissors_core::model::Network::Instagram),
        Some("Greg Hollis"),
    );
    ig.emails = vec!["greg@hollis.example".into()];
    Reconciliation {
        added: vec![ig],
        updated: vec![(old, upd)],
        verified_cuts: vec![],
        cards: vec![],
        os_joined: vec![],
    }
}
fn merges_with(
    s: &scissors_core::Session<MemoryLogStore>,
    n: &scissors_core::model::NodeId,
) -> usize {
    s.pool(now())
        .cards
        .iter()
        .filter(|c| matches!(c, Card::Merge(m) if m.nodes.contains(n)))
        .count()
}

#[test]
fn decided_people_are_not_suggested_for_a_merge() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    let Card::Node { node: gnode, .. } = greg.clone() else {
        unreachable!()
    };
    s.decide(&greg, cut(), now()).unwrap();
    s.absorb(greg_on_instagram()).unwrap();
    assert_eq!(merges_with(&s, &gnode), 0);
    // The new account is its own card, not hidden behind Greg's cut.
    let ig = s
        .graph()
        .node_of(&RecordId("instagram:greg".into()))
        .unwrap()
        .clone();
    assert!(s
        .pool(now())
        .cards
        .iter()
        .any(|c| matches!(c, Card::Node { node, .. } if *node == ig)));
}

#[test]
fn people_with_pending_cut_tasks_are_not_suggested_for_a_merge() {
    let mut s = demo_session();
    let gnode = node_named(&s, "Greg Hollis");
    let back = Card::Verification {
        kind: VerificationKind::Reappeared,
        records: vec![RecordId("contacts:greg".into())],
        at: now(),
    };
    s.absorb(cards_only(vec![back.clone()])).unwrap();
    s.decide(&back, cut_confirmed(), now()).unwrap();
    // The backup and the delete.
    assert_eq!(s.queue().pending_count(), 2);
    s.absorb(greg_on_instagram()).unwrap();
    assert_eq!(merges_with(&s, &gnode), 0);
}

#[test]
fn later_does_not_block_a_merge_suggestion() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    let Card::Node { node: gnode, .. } = greg.clone() else {
        unreachable!()
    };
    s.decide(&greg, Action::Later, now()).unwrap();
    s.absorb(greg_on_instagram()).unwrap();
    assert_eq!(merges_with(&s, &gnode), 1);
}

#[test]
fn a_huge_duplicate_chain_still_fills_the_batch() {
    use scissors_core::decisions::DecisionLog;
    let mut g = scissors_core::graph::Graph::default();
    for i in 0..300 {
        let mut r = person(
            &format!("contacts:c{i:04}"),
            scissors_core::model::Source::Contacts(phone_account()),
            Some(&format!("Person {i}")),
        );
        r.phones = vec![format!("+1555{i:07}"), format!("+1555{:07}", i + 1)];
        g.insert_record(r);
    }
    let mut s = scissors_core::Session::new(
        g,
        DecisionLog::open(MemoryLogStore::default()).unwrap(),
        DeviceId("iphone".into()),
        BATCH_SEED,
        Box::new(ChaCha8Rng::seed_from_u64(ID_SEED)),
        COUNTRY.into(),
    );
    let b = s.next_batch(now());
    assert_eq!(b.cards.len(), 10);
    for c in &b.cards {
        if let Card::Merge(m) = c {
            assert!(m.nodes.len() <= scissors_core::config::MAX_MERGE_GROUP);
        }
    }
}

/// A store whose Nth append (1-based) fails once.
struct FailOnAppend {
    inner: MemoryLogStore,
    appends: usize,
    fail_on: usize,
}
impl scissors_core::decisions::LogStore for FailOnAppend {
    fn append_durable(&mut self, b: &[u8]) -> Result<(), scissors_core::decisions::StoreError> {
        self.appends += 1;
        if self.appends == self.fail_on {
            return Err(scissors_core::decisions::StoreError::Write(
                "disk full".into(),
            ));
        }
        self.inner.append_durable(b)
    }
    fn read_all(&self) -> Result<Vec<Vec<u8>>, scissors_core::decisions::StoreError> {
        self.inner.read_all()
    }
    fn discard_last(&mut self) -> Result<(), scissors_core::decisions::StoreError> {
        self.inner.discard_last()
    }
}

#[test]
fn undo_whose_log_write_fails_changes_nothing_and_can_be_retried() {
    use scissors_core::decisions::DecisionLog;
    let store = FailOnAppend {
        inner: MemoryLogStore::default(),
        appends: 0,
        fail_on: 2,
    };
    let mut s = scissors_core::Session::new(
        demo_graph(),
        DecisionLog::open(store).unwrap(),
        DeviceId("iphone".into()),
        BATCH_SEED,
        Box::new(ChaCha8Rng::seed_from_u64(ID_SEED)),
        COUNTRY.into(),
    );
    let before = s.graph().clone();
    let m = Card::Merge(
        scissors_core::signals::duplicates::find_merge_suggestions(
            s.graph(),
            COUNTRY,
            &Default::default(),
        )
        .remove(0),
    );
    s.decide(&m, Action::SamePerson(MergeResolution::SoftLink), now())
        .unwrap();
    let merged = s.graph().clone();
    let tasks = s.queue().tasks().to_vec();
    assert!(matches!(s.undo_last(now()), Err(SessionError::Log(_))));
    assert_eq!(s.graph(), &merged);
    assert_eq!(s.log().decisions().len(), 1);
    assert_eq!(s.queue().tasks(), tasks.as_slice());
    // The snapshot survived the failed write: a retry undoes the merge.
    s.undo_last(now()).unwrap();
    assert_eq!(s.graph(), &before);
    assert_eq!(s.log().decisions().len(), 2);
}

#[test]
fn undone_delete_running_at_restart_then_verified_gone_is_restored() {
    let (mut s, id) = cut_greg_undo_while_running();
    s.queue().recover_after_restart();
    assert_eq!(
        s.queue().tasks().iter().find(|t| t.id == id).unwrap().state,
        TaskState::RecheckAfterUndo
    );
    let gid = RecordId("contacts:greg".into());
    // The re-read finds Greg gone: the delete did happen before the kill.
    s.absorb(Reconciliation {
        added: vec![],
        updated: vec![],
        verified_cuts: vec![gid.clone()],
        cards: vec![],
        os_joined: vec![],
    })
    .unwrap();
    assert!(s.queue().tasks().iter().any(|t| matches!(
        &t.kind,
        TaskKind::RestoreContact { record } if *record == gid
    ) && t.state == TaskState::Pending));
    // Greg stays in the graph while his restore is queued.
    assert!(s.graph().record(&gid).is_some());
}

fn conflict_on(rec: &str, at: scissors_core::time::Timestamp) -> Card {
    Card::Verification {
        kind: VerificationKind::ConflictingEdit,
        records: vec![RecordId(rec.into())],
        at,
    }
}

#[test]
fn a_decided_conflict_is_not_reraised_by_the_next_reread() {
    let mut s = demo_session();
    let c = conflict_on("contacts:sam", now());
    s.absorb(cards_only(vec![c.clone()])).unwrap();
    s.decide(&c, Action::KeepBoth, now()).unwrap();
    s.absorb(cards_only(vec![conflict_on(
        "contacts:sam",
        now().plus_secs(3600),
    )]))
    .unwrap();
    assert!(verification_cards(&s).is_empty());
}

#[test]
fn a_card_reported_twice_in_one_reread_is_one_card() {
    let mut s = demo_session();
    s.absorb(cards_only(vec![
        conflict_on("contacts:sam", now()),
        conflict_on("contacts:sam", now().plus_secs(1)),
    ]))
    .unwrap();
    assert_eq!(verification_cards(&s).len(), 1);
}

#[test]
fn reappearing_again_after_a_second_cut_is_a_new_card() {
    let mut s = demo_session();
    let back = |at| Card::Verification {
        kind: VerificationKind::Reappeared,
        records: vec![RecordId("contacts:greg".into())],
        at,
    };
    let first = back(now());
    s.absorb(cards_only(vec![first.clone()])).unwrap();
    s.decide(&first, cut_confirmed(), now()).unwrap();
    s.absorb(Reconciliation {
        added: vec![],
        updated: vec![],
        verified_cuts: vec![RecordId("contacts:greg".into())],
        cards: vec![],
        os_joined: vec![],
    })
    .unwrap();
    let second = back(now().plus_secs(30 * DAY));
    s.absorb(cards_only(vec![second.clone()])).unwrap();
    assert_eq!(verification_cards(&s), vec![second]);
}

// --- reconcile_source: one entry point for a whole-source re-read (§6.7) ---

use scissors_core::integrity::{ReadScope, SourceSummary};
use scissors_core::model::{Record, Source};

fn phone_source() -> Source {
    Source::Contacts(phone_account())
}

/// Every phone contact in the graph now, minus `without`.
fn phone_contacts(s: &scissors_core::Session<MemoryLogStore>, without: &[&str]) -> Vec<Record> {
    s.graph()
        .all_records()
        .filter(|r| matches!(r.source, Source::Contacts(_)))
        .filter(|r| !without.contains(&r.id.0.as_str()))
        .cloned()
        .collect()
}

fn new_contact(id: &str, name: &str) -> Record {
    person(id, phone_source(), Some(name))
}

/// Marks every unsettled removal of `rec` done, as if the user finished it.
fn finish_removals(s: &mut scissors_core::Session<MemoryLogStore>, rec: &str) {
    let ids: Vec<_> = s
        .queue()
        .tasks()
        .iter()
        .filter(|t| {
            matches!(&t.kind, TaskKind::DeleteContact { record, .. } if record.0 == rec)
                && t.state == TaskState::Pending
        })
        .map(|t| t.id.clone())
        .collect();
    assert!(!ids.is_empty(), "no pending removal of {rec}");
    for id in ids {
        s.queue().mark_done(&id).unwrap();
    }
}

fn reappeared_records(s: &scissors_core::Session<MemoryLogStore>) -> Vec<Vec<RecordId>> {
    verification_cards(s)
        .into_iter()
        .filter_map(|c| match c {
            Card::Verification {
                kind: VerificationKind::Reappeared,
                records,
                ..
            } => Some(records),
            _ => None,
        })
        .collect()
}

/// A full read of the phone account: what the graph holds, minus `without`,
/// plus `extra`.
fn full(
    s: &mut scissors_core::Session<MemoryLogStore>,
    without: &[&str],
    extra: &[Record],
) -> SourceSummary {
    let mut fresh = phone_contacts(s, without);
    fresh.extend(extra.iter().cloned());
    s.reconcile_source(&phone_source(), fresh, ReadScope::Full, now())
        .unwrap()
}

#[test]
fn reappeared_contact_after_verified_cut_gets_a_card() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut_confirmed(), now()).unwrap();
    finish_removals(&mut s, "contacts:greg");
    let back = s
        .graph()
        .record(&RecordId("contacts:greg".into()))
        .cloned()
        .unwrap();

    let gone = full(&mut s, &["contacts:greg"], &[]);
    assert_eq!(gone.verified_cuts, 1);
    assert_eq!(gone.new_cards, 0);
    assert!(s.graph().record(&back.id).is_none());

    let again = full(&mut s, &[], std::slice::from_ref(&back));
    assert_eq!(again.added, 1);
    assert_eq!(again.new_cards, 1);
    assert_eq!(reappeared_records(&s), vec![vec![back.id]]);
}

#[test]
fn reappeared_after_merge_uses_the_merged_nodes_decision() {
    use scissors_core::signals::duplicates::MergeSuggestion;
    let mut s = demo_session();
    let work = new_contact("contacts:greg-work", "Greg H. (work)");
    assert_eq!(full(&mut s, &[], std::slice::from_ref(&work)).added, 1);

    let gid = RecordId("contacts:greg".into());
    let mut nodes = vec![
        s.graph().node_of(&gid).unwrap().clone(),
        s.graph().node_of(&work.id).unwrap().clone(),
    ];
    nodes.sort();
    let merge = Card::Merge(MergeSuggestion {
        nodes,
        evidence: vec![],
        phone_nodes: 0,
        email_nodes: 0,
        photo_nodes: 0,
    });
    s.decide(&merge, Action::SamePerson(MergeResolution::SoftLink), now())
        .unwrap();
    assert_eq!(s.graph().node_of(&gid), s.graph().node_of(&work.id));

    let greg = card_named(&s, "Greg Hollis");
    assert!(matches!(
        s.decide(&greg, cut_confirmed(), now()).unwrap(),
        DecideOutcome::Recorded { .. }
    ));
    finish_removals(&mut s, "contacts:greg");
    finish_removals(&mut s, "contacts:greg-work");

    let gone = full(&mut s, &["contacts:greg", "contacts:greg-work"], &[]);
    assert_eq!(gone.verified_cuts, 2);
    assert_eq!(gone.new_cards, 0);

    let again = full(&mut s, &[], std::slice::from_ref(&work));
    assert_eq!(again.new_cards, 1);
    assert_eq!(reappeared_records(&s), vec![vec![work.id]]);
}

/// The demo's five phone contacts plus 25 more: 30 in the address book.
fn thirty_contacts() -> scissors_core::Session<MemoryLogStore> {
    let mut s = demo_session();
    let more: Vec<Record> = (0..25)
        .map(|i| new_contact(&format!("contacts:c{i:02}"), &format!("C {i}")))
        .collect();
    assert_eq!(full(&mut s, &[], &more).added, 25);
    assert_eq!(phone_contacts(&s, &[]).len(), 30);
    s
}

#[test]
fn limited_read_never_reports_disappearances() {
    let mut s = thirty_contacts();
    let generation_probe = s.graph().clone();
    let five: Vec<Record> = phone_contacts(&s, &[]).into_iter().take(5).collect();
    let sum = s
        .reconcile_source(&phone_source(), five, ReadScope::Limited, now())
        .unwrap();
    assert_eq!(
        sum,
        SourceSummary {
            added: 0,
            updated: 0,
            verified_cuts: 0,
            new_cards: 0,
            suspect_drop: false
        }
    );
    assert!(verification_cards(&s).is_empty());
    assert_eq!(phone_contacts(&s, &[]).len(), 30);
    assert_eq!(s.graph(), &generation_probe);
}

#[test]
fn limited_read_still_adds_and_updates() {
    let mut s = thirty_contacts();
    let mut maya = s
        .graph()
        .record(&RecordId("contacts:maya".into()))
        .cloned()
        .unwrap();
    maya.version = 2;
    maya.display_name = Some("Maya Chen-Ito".into());
    let sum = s
        .reconcile_source(
            &phone_source(),
            vec![maya.clone(), new_contact("contacts:zoe", "Zoe Lin")],
            ReadScope::Limited,
            now(),
        )
        .unwrap();
    assert_eq!(sum.added, 1);
    assert_eq!(sum.updated, 1);
    assert_eq!(sum.new_cards, 0);
    assert_eq!(s.graph().record(&maya.id), Some(&maya));
    assert_eq!(phone_contacts(&s, &[]).len(), 31);
}

#[test]
fn full_read_matches_reconcile_plus_absorb() {
    use scissors_core::integrity::reconcile;
    let setup = || {
        let mut s = demo_session();
        let greg = card_named(&s, "Greg Hollis");
        s.decide(&greg, cut_confirmed(), now()).unwrap();
        let maya = card_named(&s, "Maya Chen");
        s.decide(&maya, keep_confirmed(), now()).unwrap();
        s
    };
    let fresh_of = |s: &scissors_core::Session<MemoryLogStore>| {
        let mut f = phone_contacts(s, &["contacts:greg", "contacts:maya", "contacts:sam"]);
        let mut rosa = f
            .iter()
            .find(|r| r.id.0 == "contacts:rosa")
            .cloned()
            .unwrap();
        rosa.version = 2;
        rosa.emails = vec!["rosa@example.com".into()];
        f.retain(|r| r.id != rosa.id);
        f.push(rosa);
        f.push(new_contact("contacts:zoe", "Zoe Lin"));
        f
    };

    // Old path: closures built by hand.
    let mut old = setup();
    let known: Vec<Record> = phone_contacts(&old, &[]);
    let known_refs: Vec<&Record> = known.iter().collect();
    let greg_at = old.log().decisions()[0].at;
    let maya_at = old.log().decisions()[1].at;
    let decided = |r: &RecordId| match r.0.as_str() {
        "contacts:greg" => Some((cut_confirmed(), greg_at)),
        "contacts:maya" => Some((keep_confirmed(), maya_at)),
        _ => None,
    };
    let pending = |r: &RecordId| r.0 == "contacts:greg";
    let rec = reconcile(
        &phone_source(),
        &known_refs,
        &fresh_of(&old),
        &decided,
        &pending,
        now(),
    );
    old.absorb(rec).unwrap();

    // New path.
    let mut new = setup();
    let fresh = fresh_of(&new);
    let sum = new
        .reconcile_source(&phone_source(), fresh, ReadScope::Full, now())
        .unwrap();
    assert_eq!(
        sum,
        SourceSummary {
            added: 1,
            updated: 1,
            verified_cuts: 1,
            new_cards: 2,
            suspect_drop: false
        }
    );
    assert_eq!(new.graph(), old.graph());
    assert_eq!(new.pool(now()), old.pool(now()));
    assert_eq!(new.snapshot(), old.snapshot());
}

#[test]
fn cut_again_on_a_reappeared_card_then_gone_is_verified() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut_confirmed(), now()).unwrap();
    finish_removals(&mut s, "contacts:greg");
    let back = s
        .graph()
        .record(&RecordId("contacts:greg".into()))
        .cloned()
        .unwrap();
    full(&mut s, &["contacts:greg"], &[]);
    full(&mut s, &[], std::slice::from_ref(&back));

    let card = verification_cards(&s).into_iter().next().unwrap();
    s.decide(&card, cut_confirmed(), now()).unwrap();
    finish_removals(&mut s, "contacts:greg");
    let gone = full(&mut s, &["contacts:greg"], &[]);
    assert_eq!(gone.verified_cuts, 1);
    assert_eq!(gone.new_cards, 0);
    assert!(s.graph().record(&back.id).is_none());
}

#[test]
fn kept_on_a_reappeared_card_then_let_go_and_back_is_just_added() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut_confirmed(), now()).unwrap();
    finish_removals(&mut s, "contacts:greg");
    let back = s
        .graph()
        .record(&RecordId("contacts:greg".into()))
        .cloned()
        .unwrap();
    full(&mut s, &["contacts:greg"], &[]);
    full(&mut s, &[], std::slice::from_ref(&back));
    let reappeared = verification_cards(&s).into_iter().next().unwrap();
    s.decide(&reappeared, keep_confirmed(), now()).unwrap();

    // Gone again: kept, so it is a disappearance card; let go.
    let gone = full(&mut s, &["contacts:greg"], &[]);
    assert_eq!(gone.verified_cuts, 0);
    assert_eq!(gone.new_cards, 1);
    let disappeared = verification_cards(&s).into_iter().next().unwrap();
    assert!(matches!(
        disappeared,
        Card::Verification {
            kind: VerificationKind::Disappeared {
                decided_keep_at: Some(_)
            },
            ..
        }
    ));
    s.decide(&disappeared, Action::LetGo, now()).unwrap();
    assert!(s.graph().record(&back.id).is_none());

    // Back again a day later (a new card would not share the old card's
    // key): the last decision was Keep, so nothing to verify.
    let mut fresh = phone_contacts(&s, &[]);
    fresh.push(back.clone());
    let later = scissors_core::time::Timestamp(now().0 + DAY);
    let again = s
        .reconcile_source(&phone_source(), fresh, ReadScope::Full, later)
        .unwrap();
    assert_eq!(again.added, 1);
    assert_eq!(again.new_cards, 0);
}

#[test]
fn undone_cut_after_removal_is_not_reported_as_reappeared() {
    let mut s = demo_session();
    let greg = card_named(&s, "Greg Hollis");
    s.decide(&greg, cut_confirmed(), now()).unwrap();
    finish_removals(&mut s, "contacts:greg");
    let back = s
        .graph()
        .record(&RecordId("contacts:greg".into()))
        .cloned()
        .unwrap();
    full(&mut s, &["contacts:greg"], &[]);
    assert!(s.graph().record(&back.id).is_none());
    s.undo_last(now()).unwrap();

    // The restore brought him back.
    let sum = full(&mut s, &[], &[back]);
    assert_eq!(sum.added, 1);
    assert_eq!(sum.new_cards, 0);
}

#[test]
fn renamed_account_is_the_same_source() {
    let mut s = demo_session();
    let mut renamed = phone_account();
    renamed.display = "iCloud (renamed)".into();
    let fresh = phone_contacts(&s, &[]);
    let sum = s
        .reconcile_source(&Source::Contacts(renamed), fresh, ReadScope::Full, now())
        .unwrap();
    assert_eq!(sum.new_cards, 0);
    assert_eq!(sum.added, 0);
}

// ---- Task 6: review a mass disappearance one by one (§6.7) ----

fn mass_card(count: usize, at: scissors_core::time::Timestamp) -> Card {
    Card::Verification {
        kind: VerificationKind::MassDisappearance {
            source: scissors_core::model::Source::Contacts(phone_account()),
            count,
        },
        records: (0..count)
            .map(|i| RecordId(format!("contacts:gone{i:02}")))
            .collect(),
        at,
    }
}

fn is_mass(c: &Card) -> bool {
    matches!(
        c,
        Card::Verification {
            kind: VerificationKind::MassDisappearance { .. },
            ..
        }
    )
}

fn session_with_mass_card() -> (scissors_core::Session<MemoryLogStore>, Card) {
    let mut s = demo_session();
    let mass = mass_card(25, now());
    s.absorb(cards_only(vec![mass.clone()])).unwrap();
    assert_eq!(verification_cards(&s), vec![mass.clone()]);
    (s, mass)
}

#[test]
fn review_one_by_one_expands_the_mass_card() {
    let (mut s, mass) = session_with_mass_card();
    assert_eq!(
        s.decide(&mass, Action::ReviewIndividually, now()).unwrap(),
        DecideOutcome::Recorded { tasks: 0 }
    );
    let cards = verification_cards(&s);
    assert_eq!(cards.len(), 25);
    assert!(cards.iter().all(|c| !is_mass(c)));
    let Card::Verification { records: all, .. } = &mass else {
        unreachable!()
    };
    for (c, r) in cards.iter().zip(all) {
        assert_eq!(
            c,
            &Card::Verification {
                kind: VerificationKind::Disappeared {
                    decided_keep_at: None
                },
                records: vec![r.clone()],
                at: now(),
            }
        );
    }
}

#[test]
fn review_one_by_one_is_rejected_elsewhere() {
    let mut s = demo_session();
    let c = card_named(&s, "Greg Hollis");
    assert!(matches!(
        s.decide(&c, Action::ReviewIndividually, now()),
        Err(SessionError::InvalidDecision(
            scissors_core::session::InvalidDecision::ActionNotForCard
        ))
    ));
    let one = disappeared("contacts:maya", now());
    s.absorb(cards_only(vec![one.clone()])).unwrap();
    assert!(matches!(
        s.decide(&one, Action::ReviewIndividually, now()),
        Err(SessionError::InvalidDecision(
            scissors_core::session::InvalidDecision::ActionNotForCard
        ))
    ));
    assert_eq!(s.log().decisions().len(), 0);
}

#[test]
fn undo_review_one_by_one_brings_the_mass_card_back() {
    let (mut s, mass) = session_with_mass_card();
    let before = s.graph().clone();
    s.decide(&mass, Action::ReviewIndividually, now()).unwrap();
    s.undo_last(now()).unwrap();
    assert_eq!(verification_cards(&s), vec![mass]);
    assert_eq!(s.graph(), &before);
}

#[test]
fn a_child_decision_is_undone_before_the_expansion() {
    // Undo is last-in first-out: a child's decision has to be undone first,
    // after which the expansion can be undone too.
    let (mut s, mass) = session_with_mass_card();
    s.decide(&mass, Action::ReviewIndividually, now()).unwrap();
    let child = verification_cards(&s).remove(0);
    s.decide(&child, Action::Restore, now()).unwrap();
    s.undo_last(now()).unwrap();
    assert_eq!(verification_cards(&s).len(), 25);
    s.undo_last(now()).unwrap();
    assert_eq!(verification_cards(&s), vec![mass]);
}

#[test]
fn a_repeated_report_of_an_expanded_mass_card_adds_nothing() {
    let (mut s, mass) = session_with_mass_card();
    s.decide(&mass, Action::ReviewIndividually, now()).unwrap();
    s.absorb(cards_only(vec![mass_card(25, now().plus_secs(DAY))]))
        .unwrap();
    let cards = verification_cards(&s);
    assert_eq!(cards.len(), 25);
    assert!(cards.iter().all(|c| !is_mass(c)));
}

#[test]
fn review_one_by_one_labels_the_mass_card() {
    let (s, mass) = session_with_mass_card();
    assert_eq!(
        s.labels(&mass).review_one_by_one.as_deref(),
        Some("Review one by one")
    );
    let c = card_named(&s, "Greg Hollis");
    assert_eq!(s.labels(&c).review_one_by_one, None);
}

#[test]
fn review_one_by_one_handles_a_very_large_mass_card() {
    let mut s = demo_session();
    let mass = mass_card(5000, now());
    s.absorb(cards_only(vec![mass.clone()])).unwrap();
    s.decide(&mass, Action::ReviewIndividually, now()).unwrap();
    let cards = verification_cards(&s);
    assert_eq!(cards.len(), 5000);
    assert!(cards.iter().all(|c| !is_mass(c)));
    s.undo_last(now()).unwrap();
    assert_eq!(verification_cards(&s), vec![mass]);
}

// ---- Task 7: one card per person while a verification is open ----

fn batches_over_seeds(
    s: &scissors_core::Session<MemoryLogStore>,
    seeds: std::ops::Range<u64>,
) -> Vec<Vec<Card>> {
    use scissors_core::deck::batch::{compose_batch, CalibrationHistory};
    seeds
        .map(|seed| {
            compose_batch(
                &s.pool(now()),
                &mut CalibrationHistory::default(),
                &mut ChaCha8Rng::seed_from_u64(seed),
                now(),
            )
            .cards
        })
        .collect()
}

fn is_node_of(c: &Card, node: &scissors_core::model::NodeId) -> bool {
    matches!(c, Card::Node { node: n, .. } if n == node)
}

fn is_verification(c: &Card) -> bool {
    matches!(c, Card::Verification { .. })
}

fn reappeared(rec: &str) -> Card {
    Card::Verification {
        kind: VerificationKind::Reappeared,
        records: vec![RecordId(rec.into())],
        at: now(),
    }
}

#[test]
fn reappeared_record_is_not_also_a_node_card() {
    let mut s = demo_session();
    let maya = node_named(&s, "Maya Chen");
    s.absorb(cards_only(vec![reappeared("contacts:maya")]))
        .unwrap();
    let batches = batches_over_seeds(&s, 0..50);
    assert!(batches.iter().any(|b| b.iter().any(is_verification)));
    assert!(batches.iter().any(|b| !b.is_empty()));
    for b in &batches {
        assert!(!b.iter().any(|c| is_node_of(c, &maya)));
    }
}

#[test]
fn node_with_open_disappeared_card_is_held() {
    let mut s = demo_session();
    let maya = node_named(&s, "Maya Chen");
    s.absorb(cards_only(vec![disappeared("contacts:maya", now())]))
        .unwrap();
    let batches = batches_over_seeds(&s, 0..50);
    assert!(batches.iter().any(|b| b.iter().any(is_verification)));
    for b in &batches {
        assert!(!b.iter().any(|c| is_node_of(c, &maya)));
    }
    // A reconciliation-added record with a Reappeared card is held the same way.
    assert!(s.pool(now()).held_records.contains_key(&maya));
}

#[test]
fn open_mass_card_holds_all_its_records() {
    let mut s = demo_session();
    let recs = ["contacts:maya", "contacts:greg", "contacts:sam"];
    let mass = Card::Verification {
        kind: VerificationKind::MassDisappearance {
            source: scissors_core::model::Source::Contacts(phone_account()),
            count: 25,
        },
        records: recs.iter().map(|r| RecordId((*r).into())).collect(),
        at: now(),
    };
    s.absorb(cards_only(vec![mass])).unwrap();
    let held: Vec<_> = ["Maya Chen", "Greg Hollis", "Sam Ortiz"]
        .iter()
        .map(|n| node_named(&s, n))
        .collect();
    for b in &batches_over_seeds(&s, 0..50) {
        assert!(!b.iter().any(|c| held.iter().any(|n| is_node_of(c, n))));
    }
}

#[test]
fn expanded_mass_children_hold_their_records() {
    let mut s = demo_session();
    let mass = Card::Verification {
        kind: VerificationKind::MassDisappearance {
            source: scissors_core::model::Source::Contacts(phone_account()),
            count: 2,
        },
        records: vec![
            RecordId("contacts:maya".into()),
            RecordId("contacts:greg".into()),
        ],
        at: now(),
    };
    s.absorb(cards_only(vec![mass.clone()])).unwrap();
    s.decide(&mass, Action::ReviewIndividually, now()).unwrap();
    let held = [node_named(&s, "Maya Chen"), node_named(&s, "Greg Hollis")];
    let batches = batches_over_seeds(&s, 0..50);
    assert!(batches.iter().any(|b| b.iter().any(is_verification)));
    for b in &batches {
        assert!(!b.iter().any(|c| held.iter().any(|n| is_node_of(c, n))));
    }
}

#[test]
fn held_node_returns_after_the_verification_is_decided() {
    let mut s = demo_session();
    let maya = node_named(&s, "Maya Chen");
    let v = disappeared("contacts:maya", now());
    s.absorb(cards_only(vec![v.clone()])).unwrap();
    assert!(!batches_over_seeds(&s, 0..50)
        .iter()
        .any(|b| b.iter().any(|c| is_node_of(c, &maya))));
    s.decide(&v, Action::Restore, now()).unwrap();
    assert!(batches_over_seeds(&s, 0..50)
        .iter()
        .any(|b| b.iter().any(|c| is_node_of(c, &maya))));
}

#[test]
fn explicit_joined_groups_merge_into_one_person() {
    let mut s = demo_session();
    let a = new_contact("contacts:joined-a", "Jo Linked");
    let b = new_contact("contacts:joined-b", "Joanna Linked");
    let (ida, idb) = (a.id.clone(), b.id.clone());
    let mut fresh = phone_contacts(&s, &[]);
    fresh.extend([a, b]);
    s.reconcile_source_joined(
        &phone_source(),
        fresh,
        ReadScope::Full,
        now(),
        vec![vec![
            ida.clone(),
            idb.clone(),
            RecordId("contacts:unknown".into()),
        ]],
    )
    .unwrap();
    assert_eq!(s.graph().node_of(&ida), s.graph().node_of(&idb));
    assert!(s.graph().node_of(&ida).is_some());
}

fn joined_read(
    s: &mut scissors_core::Session<MemoryLogStore>,
    extra: &[Record],
    group: &[&Record],
) {
    let mut fresh = phone_contacts(s, &[]);
    fresh.extend(extra.iter().cloned());
    s.reconcile_source_joined(
        &phone_source(),
        fresh,
        ReadScope::Full,
        now(),
        vec![group.iter().map(|r| r.id.clone()).collect()],
    )
    .unwrap();
}

#[test]
fn rereading_an_already_joined_group_does_not_block_undo() {
    let mut s = demo_session();
    let a = new_contact("contacts:joined-a", "Jo Linked");
    let b = new_contact("contacts:joined-b", "Joanna Linked");
    joined_read(&mut s, &[a.clone(), b.clone()], &[&a, &b]);
    let m = merge_card(&mut s);
    s.decide(&m, Action::SamePerson(MergeResolution::SoftLink), now())
        .unwrap();
    let generation = s.snapshot().generation;
    // A routine re-read passes the same group again.
    joined_read(&mut s, &[], &[&a, &b]);
    assert_eq!(s.snapshot().generation, generation);
    s.undo_last(now()).unwrap();
}

#[test]
fn a_joined_group_spanning_two_nodes_on_a_later_read_merges_them() {
    let mut s = demo_session();
    let a = new_contact("contacts:joined-a", "Jo Linked");
    let b = new_contact("contacts:joined-b", "Joanna Linked");
    joined_read(&mut s, &[a.clone(), b.clone()], &[]);
    assert_ne!(s.graph().node_of(&a.id), s.graph().node_of(&b.id));
    let generation = s.snapshot().generation;
    joined_read(&mut s, &[], &[&a, &b]);
    assert_eq!(s.graph().node_of(&a.id), s.graph().node_of(&b.id));
    assert!(s.snapshot().generation > generation);
}

/// The deck shows the frequency question up front on exactly the cards
/// `decide` would answer with `NeedsAnswerFirst`.
#[test]
fn needs_answer_matches_what_decide_asks_for() {
    let mut s = demo_session();
    let u = unclear_card(&mut s);
    assert!(s.needs_answer(&u, now()));
    let fresh = fresh_card(&mut s);
    assert!(!s.needs_answer(&fresh, now()));
    s.decide(&u, answer(FrequencyAnswer::FewTimesAYear), now())
        .unwrap();
    // Still unclear, but answered: no longer asked.
    assert!(!s.needs_answer(&u, now()));
}

// ---- Final review item 4: undo keeps other people's reappearance memory ----

/// Decides a Keep or Cut, answering the frequency question first if asked.
fn decide_final(s: &mut scissors_core::Session<MemoryLogStore>, name: &str, a: Action) {
    let c = card_named(s, name);
    if s.decide(&c, a.clone(), now()).unwrap() == DecideOutcome::NeedsAnswerFirst {
        s.decide(&c, answer(FrequencyAnswer::Never), now()).unwrap();
        let c = card_named(s, name);
        assert!(matches!(
            s.decide(&c, a, now()).unwrap(),
            DecideOutcome::Recorded { .. }
        ));
    }
}

fn contacts_of(s: &scissors_core::Session<MemoryLogStore>) -> Vec<Record> {
    s.graph()
        .all_records()
        .filter(|r| matches!(r.source, Source::Contacts(_)))
        .cloned()
        .collect()
}

fn finish_deletes(s: &mut scissors_core::Session<MemoryLogStore>) {
    let ids: Vec<_> = s
        .queue()
        .tasks()
        .iter()
        .filter(|t| {
            matches!(t.kind, TaskKind::DeleteContact { .. }) && t.state == TaskState::Pending
        })
        .map(|t| t.id.clone())
        .collect();
    for id in ids {
        s.queue().mark_done(&id).unwrap();
    }
}

#[test]
fn undoing_one_verified_cut_keeps_another_cut_made_in_the_same_second() {
    let mut s = demo_session();
    let src = Source::Contacts(phone_account());
    let greg_id = RecordId("contacts:greg".into());
    let rosa_id = RecordId("contacts:rosa".into());
    let greg = s.graph().record(&greg_id).cloned().unwrap();
    let rosa = s.graph().record(&rosa_id).cloned().unwrap();
    // Two cuts with the same action at the same time.
    decide_final(&mut s, "Greg Hollis", cut_confirmed());
    decide_final(&mut s, "Rosa Díaz", cut_confirmed());
    finish_deletes(&mut s);
    let without: Vec<Record> = contacts_of(&s)
        .into_iter()
        .filter(|r| r.id != greg_id && r.id != rosa_id)
        .collect();
    let sum = s
        .reconcile_source(&src, without.clone(), ReadScope::Full, now())
        .unwrap();
    assert_eq!(sum.verified_cuts, 2);

    // Undo Rosa's cut only.
    s.undo_last(now()).unwrap();

    // Greg comes back: his cut is still remembered, so it is a reappearance.
    let mut fresh = without;
    fresh.push(greg);
    fresh.push(rosa);
    s.reconcile_source(&src, fresh, ReadScope::Full, now())
        .unwrap();
    let reappeared: Vec<Vec<RecordId>> = s
        .pool(now())
        .cards
        .into_iter()
        .filter_map(|c| match c {
            Card::Verification {
                kind: VerificationKind::Reappeared,
                records,
                ..
            } => Some(records),
            _ => None,
        })
        .collect();
    assert_eq!(reappeared, vec![vec![greg_id]]);
}

// ---- Final review item 5: a read that loses most of a source is suspect ----

fn session_with_contacts(n: usize) -> (scissors_core::Session<MemoryLogStore>, Vec<Record>) {
    use scissors_core::decisions::DecisionLog;
    use scissors_core::graph::Graph;
    let mut s = scissors_core::Session::new(
        Graph::default(),
        DecisionLog::open(MemoryLogStore::default()).unwrap(),
        DeviceId("iphone".into()),
        BATCH_SEED,
        Box::new(ChaCha8Rng::seed_from_u64(ID_SEED)),
        COUNTRY.into(),
    );
    let all: Vec<Record> = (0..n)
        .map(|i| {
            let mut r = new_contact(&format!("contacts:p{i:03}"), &format!("Person {i:03}"));
            r.last_interaction = Some(days_ago(800));
            r
        })
        .collect();
    s.reconcile_source(&phone_source(), all.clone(), ReadScope::Full, now())
        .unwrap();
    (s, all)
}

fn graph_contacts(s: &scissors_core::Session<MemoryLogStore>) -> usize {
    s.graph()
        .all_records()
        .filter(|r| matches!(r.source, Source::Contacts(_)))
        .count()
}

#[test]
fn a_full_read_of_nothing_for_a_large_source_is_suspect() {
    let (mut s, _) = session_with_contacts(100);
    let sum = s
        .reconcile_source(&phone_source(), vec![], ReadScope::Full, now())
        .unwrap();
    assert!(sum.suspect_drop);
    assert_eq!((sum.new_cards, sum.verified_cuts), (0, 0));
    assert!(verification_cards(&s).is_empty());
    assert_eq!(graph_contacts(&s), 100);
}

#[test]
fn losing_more_than_half_of_a_source_is_suspect() {
    let (mut s, all) = session_with_contacts(100);
    let sum = s
        .reconcile_source(&phone_source(), all[..40].to_vec(), ReadScope::Full, now())
        .unwrap();
    assert!(sum.suspect_drop);
    assert_eq!(sum.new_cards, 0);
    assert_eq!(graph_contacts(&s), 100);
}

#[test]
fn losing_less_than_half_is_a_normal_mass_disappearance() {
    let (mut s, all) = session_with_contacts(100);
    let sum = s
        .reconcile_source(&phone_source(), all[..70].to_vec(), ReadScope::Full, now())
        .unwrap();
    assert!(!sum.suspect_drop);
    assert_eq!(sum.new_cards, 1);
    assert!(matches!(
        verification_cards(&s)[..],
        [Card::Verification {
            kind: VerificationKind::MassDisappearance { count: 30, .. },
            ..
        }]
    ));
}

#[test]
fn an_account_the_app_knows_was_removed_is_processed_normally() {
    let (mut s, _) = session_with_contacts(100);
    let sum = s
        .reconcile_source(&phone_source(), vec![], ReadScope::AccountRemoved, now())
        .unwrap();
    assert!(!sum.suspect_drop);
    assert_eq!(sum.new_cards, 1);
}

#[test]
fn a_small_source_read_as_empty_is_suspect() {
    let (mut s, _) = session_with_contacts(10);
    let sum = s
        .reconcile_source(&phone_source(), vec![], ReadScope::Full, now())
        .unwrap();
    assert!(sum.suspect_drop);
    assert_eq!(sum.new_cards, 0);
    // A single contact gone from a small source is a normal disappearance.
    let (mut s, all) = session_with_contacts(10);
    let sum = s
        .reconcile_source(&phone_source(), all[1..].to_vec(), ReadScope::Full, now())
        .unwrap();
    assert!(!sum.suspect_drop);
    assert_eq!(sum.new_cards, 1);
}

/// Contacts the user cut are expected to go: they don't count towards a
/// suspect drop, so pruning most of an account still verifies the cuts.
#[test]
fn cuts_carried_out_are_not_a_suspect_drop() {
    let (mut s, all) = session_with_contacts(40);
    for r in &all[..30] {
        let node = s.graph().node_of(&r.id).unwrap().clone();
        let card = Card::Node {
            kind: scissors_core::deck::cards::classify_node(s.graph(), &node, now()),
            node,
        };
        assert!(matches!(
            s.decide(&card, cut_confirmed(), now()).unwrap(),
            DecideOutcome::Recorded { .. }
        ));
    }
    let sum = s
        .reconcile_source(&phone_source(), all[30..].to_vec(), ReadScope::Full, now())
        .unwrap();
    assert!(!sum.suspect_drop);
    assert_eq!(sum.verified_cuts, 30);
    assert_eq!(graph_contacts(&s), 10);
}

// ---- Final review item 3: "changed since the decision" (§11.1) ----

#[test]
fn a_contact_edited_after_its_cut_stops_the_delete() {
    use scissors_core::tasks::queue::{ClaimOutcome, Precondition, PreconditionCheck};
    struct AppSaysOk;
    impl PreconditionCheck for AppSaysOk {
        fn check(&self, _: &scissors_core::tasks::Task) -> Precondition {
            Precondition::Ok
        }
    }
    let mut s = demo_session();
    let gid = RecordId("contacts:greg".into());
    let v = s.graph().record(&gid).unwrap().version;
    decide_final(&mut s, "Greg Hollis", cut_confirmed());
    let (task, carried) = s
        .queue()
        .tasks()
        .iter()
        .find_map(|t| match &t.kind {
            TaskKind::DeleteContact {
                record, version, ..
            } if *record == gid => Some((t.id.clone(), *version)),
            _ => None,
        })
        .unwrap();
    assert_eq!(carried, v);

    // Greg's number is edited outside the app before the delete runs.
    let mut fresh = contacts_of(&s);
    for r in &mut fresh {
        if r.id == gid {
            r.phones = vec!["+1 555 0199".into()];
            r.version = v + 1;
        }
    }
    let sum = s
        .reconcile_source(
            &Source::Contacts(phone_account()),
            fresh,
            ReadScope::Full,
            now(),
        )
        .unwrap();
    assert_eq!(sum.updated, 1);
    let device = s.device().clone();
    assert_eq!(
        s.queue()
            .claim_and_check(&task, &device, &AppSaysOk)
            .unwrap(),
        ClaimOutcome::StoppedForVerification
    );
    let state = s
        .queue()
        .tasks()
        .iter()
        .find(|t| t.id == task)
        .unwrap()
        .state
        .clone();
    assert_eq!(state, TaskState::StoppedForVerification);
}

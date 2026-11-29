mod common;

use common::*;
use scissors_core::decisions::{Action, MergeResolution};
use scissors_core::deck::cards::{Card, CardKind, VerificationKind};
use scissors_core::integrity::Reconciliation;
use scissors_core::model::{FrequencyAnswer, RecordId};
use scissors_core::tasks::{TaskKind, TaskState};
use scissors_core::{DecideOutcome, SessionError};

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
    let c = any_card(&mut s);
    assert!(s.decide(&c, keep_confirmed(), now()).is_err());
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
    let last = s.log().decisions().last().unwrap();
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
    });
    assert!(s.graph().record(&gid).is_none());
    assert_eq!(s.queue().pending_count(), 0);
    assert!(s.queue().tasks().iter().all(|t| t.state == TaskState::Done));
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
    });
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
    });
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

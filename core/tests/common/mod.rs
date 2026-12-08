//! Demo data for the end-to-end session tests: the mockup's sample people.
#![allow(dead_code)]

use std::collections::BTreeSet;

use rand::{RngCore, SeedableRng};
use rand_chacha::ChaCha8Rng;

use scissors_core::decisions::{Action, DecisionLog, MemoryLogStore};
use scissors_core::deck::cards::{classify_node, Card, CardKind};
use scissors_core::graph::Graph;
use scissors_core::model::{
    AccountRef, Answer, DeviceId, FrequencyAnswer, Network, NodeId, Record, RecordId, Source,
};
use scissors_core::signals::duplicates::find_merge_suggestions;
use scissors_core::time::Timestamp;
use scissors_core::Session;

pub const DAY: i64 = 86_400;
pub const COUNTRY: &str = "1";

pub fn now() -> Timestamp {
    Timestamp(1_800_000_000)
}
pub fn days_ago(d: i64) -> Timestamp {
    Timestamp(now().0 - d * DAY)
}

pub fn phone_account() -> AccountRef {
    AccountRef {
        id: "icloud".into(),
        display: "iCloud".into(),
        read_only: false,
        also_in: "Also on your iPad".into(),
    }
}

pub fn person(id: &str, source: Source, name: Option<&str>) -> Record {
    Record {
        id: RecordId(id.into()),
        source,
        native_id: id.into(),
        handle: None,
        display_name: name.map(str::to_string),
        phones: vec![],
        emails: vec![],
        photo_hash: None,
        default_avatar: false,
        is_group: false,
        account_created: None,
        following: None,
        followers: None,
        mutuals: 1,
        last_interaction: None,
        last_post: None,
        connected_since: None,
        edited_at: None,
        version: 1,
    }
}
fn contact(id: &str, name: Option<&str>) -> Record {
    person(id, Source::Contacts(phone_account()), name)
}
fn net(id: &str, n: Network, name: &str) -> Record {
    person(id, Source::Network(n), Some(name))
}

/// Three fresh, four stale, two unclear, one bot and one merge pair.
pub fn demo_graph() -> Graph {
    let mut g = Graph::default();
    // Fresh.
    let mut r = contact("contacts:maya", Some("Maya Chen"));
    r.last_interaction = Some(days_ago(10));
    g.insert_record(r);
    let mut r = net("telegram:leo", Network::Telegram, "Leo Park");
    r.last_interaction = Some(days_ago(5));
    g.insert_record(r);
    let mut r = net("instagram:ana", Network::Instagram, "Ana Ruiz");
    r.mutuals = 14;
    g.insert_record(r);
    // Stale.
    for (id, src, name, days) in [
        ("contacts:greg", None, "Greg Hollis", 800),
        (
            "instagram:priya",
            Some(Network::Instagram),
            "Priya Nair",
            500,
        ),
        ("linkedin:tom", Some(Network::LinkedIn), "Tom Becker", 700),
        ("facebook:dana", Some(Network::Facebook), "Dana Fox", 400),
    ] {
        let mut r = match src {
            None => contact(id, Some(name)),
            Some(n) => net(id, n, name),
        };
        r.last_interaction = Some(days_ago(days));
        g.insert_record(r);
    }
    // Unclear.
    g.insert_record(contact("contacts:sam", Some("Sam Ortiz")));
    let mut r = contact("contacts:nameless", None);
    r.phones = vec!["+1 (555) 010-4290".into()];
    g.insert_record(r);
    // Bot.
    let mut r = net("x:crypto", Network::X, "crypto_gains_4u");
    r.account_created = Some(days_ago(5));
    r.default_avatar = true;
    r.mutuals = 0;
    r.following = Some(4_000);
    r.followers = Some(3);
    g.insert_record(r);
    // Merge pair: same phone in Contacts and WhatsApp.
    let mut r = contact("contacts:rosa", Some("Rosa Díaz"));
    r.phones = vec!["+1 555 010 7781".into()];
    g.insert_record(r);
    let mut r = net("whatsapp:rosa", Network::WhatsApp, "Rosa Diaz");
    r.phones = vec!["+15550107781".into()];
    g.insert_record(r);
    g
}

pub const BATCH_SEED: u64 = 42;
pub const ID_SEED: u64 = 1_000;

pub fn demo_session_with(store: MemoryLogStore) -> Session<MemoryLogStore> {
    demo_session_with_ids(store, Box::new(ChaCha8Rng::seed_from_u64(ID_SEED)))
}
pub fn demo_session_with_ids(
    store: MemoryLogStore,
    ids: Box<dyn RngCore + Send>,
) -> Session<MemoryLogStore> {
    Session::new(
        demo_graph(),
        DecisionLog::open(store).unwrap(),
        DeviceId("iphone".into()),
        BATCH_SEED,
        ids,
        COUNTRY.into(),
    )
}
pub fn demo_session() -> Session<MemoryLogStore> {
    demo_session_with(MemoryLogStore::default())
}
pub fn demo_session_failing_store() -> Session<MemoryLogStore> {
    demo_session_with(MemoryLogStore {
        fail_next: true,
        ..Default::default()
    })
}

pub fn kind(c: &Card) -> CardKind {
    match c {
        Card::Node { kind, .. } => kind.clone(),
        Card::Merge(_) => CardKind::Merge,
        Card::Verification { .. } => CardKind::Verification,
    }
}

pub fn node_named(s: &Session<MemoryLogStore>, name: &str) -> NodeId {
    let g = s.graph();
    let r = g
        .all_records()
        .find(|r| r.display_name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no record named {name}"));
    g.node_of(&r.id).unwrap().clone()
}
pub fn card_named(s: &Session<MemoryLogStore>, name: &str) -> Card {
    let node = node_named(s, name);
    let kind = classify_node(s.graph(), &node, now());
    Card::Node { node, kind }
}
pub fn fresh_card(s: &mut Session<MemoryLogStore>) -> Card {
    let c = card_named(s, "Maya Chen");
    assert_eq!(kind(&c), CardKind::Fresh);
    c
}
pub fn unclear_card(s: &mut Session<MemoryLogStore>) -> Card {
    let c = card_named(s, "Sam Ortiz");
    assert_eq!(kind(&c), CardKind::Unclear);
    c
}
pub fn any_card(s: &mut Session<MemoryLogStore>) -> Card {
    s.next_batch(now()).cards.into_iter().next().unwrap()
}
pub fn merge_card(s: &mut Session<MemoryLogStore>) -> Card {
    let m = find_merge_suggestions(s.graph(), COUNTRY, &BTreeSet::new())
        .into_iter()
        .next()
        .expect("demo has a merge pair");
    Card::Merge(m)
}
/// Soft links held by the nodes of a merge card that still exist.
pub fn soft_links_of(s: &Session<MemoryLogStore>, c: &Card) -> usize {
    let Card::Merge(m) = c else {
        panic!("not a merge card")
    };
    m.nodes
        .iter()
        .filter_map(|n| s.graph().node(n))
        .map(|n| n.soft_links.len())
        .sum()
}

pub fn keep() -> Action {
    Action::Keep { confirmed: false }
}
pub fn keep_confirmed() -> Action {
    Action::Keep { confirmed: true }
}
pub fn cut() -> Action {
    Action::Cut {
        confirmed: false,
        report: false,
        already_removed_on: None,
    }
}
pub fn cut_confirmed() -> Action {
    Action::Cut {
        confirmed: true,
        report: false,
        already_removed_on: None,
    }
}
pub fn answer(f: FrequencyAnswer) -> Action {
    Action::Answer(Answer {
        frequency: f,
        channels: vec![],
        at: now(),
    })
}

struct PreconditionOk;
impl scissors_core::tasks::queue::PreconditionCheck for PreconditionOk {
    fn check(&self, _: &scissors_core::tasks::Task) -> scissors_core::tasks::queue::Precondition {
        scissors_core::tasks::queue::Precondition::Ok
    }
}

/// Starts processing and runs every backup the plan offers to success, as the
/// app does before any delete or combine may run; returns the plan after that.
pub fn plan_after_backups(
    s: &mut Session<MemoryLogStore>,
    dev: &DeviceId,
) -> scissors_core::tasks::queue::ProcessingPlan {
    use scissors_core::tasks::TaskKind;
    let plan = s.queue().start_processing(dev);
    for id in &plan.background {
        let is_backup = s
            .queue()
            .tasks()
            .iter()
            .any(|t| &t.id == id && matches!(t.kind, TaskKind::Backup { .. }));
        if is_backup {
            s.queue().claim_and_check(id, dev, &PreconditionOk).unwrap();
            s.queue().on_success(id).unwrap();
        }
    }
    s.queue().start_processing(dev)
}

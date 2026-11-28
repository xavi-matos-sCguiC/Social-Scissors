//! Cards the swipe deck shows, their stable keys, and their titles.

use crate::graph::Graph;
use crate::model::{NodeId, Record, RecordId, Source};
use crate::signals::bots::assess_bot;
use crate::signals::duplicates::MergeSuggestion;
use crate::signals::freshness::{freshness, Freshness};
use crate::time::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CardKind {
    Verification,
    Merge,
    Bot,
    Unclear,
    Stale,
    Fresh,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum VerificationKind {
    Disappeared { decided_keep_at: Option<Timestamp> },
    Reappeared,
    ConflictingEdit,
    MassDisappearance { source: Source, count: usize },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Card {
    Node {
        node: NodeId,
        kind: CardKind,
    },
    Merge(MergeSuggestion),
    Verification {
        kind: VerificationKind,
        records: Vec<RecordId>,
        at: Timestamp,
    },
}

/// Stable key the decision log uses to refer to a card.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CardRef {
    Node(NodeId),
    Merge(Vec<NodeId>),
    Verification(String),
}

pub fn card_ref(c: &Card) -> CardRef {
    match c {
        Card::Node { node, .. } => CardRef::Node(node.clone()),
        Card::Merge(m) => {
            let mut nodes = m.nodes.clone();
            nodes.sort();
            CardRef::Merge(nodes)
        }
        Card::Verification { kind, records, .. } => {
            let mut ids: Vec<&str> = records.iter().map(|r| r.0.as_str()).collect();
            ids.sort_unstable();
            let kind_json = serde_json::to_string(kind).unwrap_or_default();
            let mut input = kind_json;
            for id in ids {
                input.push('\n');
                input.push_str(id);
            }
            let digest = Sha256::digest(input.as_bytes());
            CardRef::Verification(digest.iter().map(|b| format!("{b:02x}")).collect())
        }
    }
}

/// A suspected bot is a `Bot` card; everyone else follows their freshness.
pub fn classify_node(g: &Graph, n: &NodeId, now: Timestamp) -> CardKind {
    let suspected = g
        .node(n)
        .is_some_and(|node| node.records.iter().any(|r| assess_bot(g, r, now).suspected));
    if suspected {
        return CardKind::Bot;
    }
    match freshness(g, n, now) {
        Freshness::Fresh(_) => CardKind::Fresh,
        Freshness::Stale => CardKind::Stale,
        Freshness::Unclear => CardKind::Unclear,
    }
}

fn non_empty(s: &str) -> Option<&str> {
    let t = s.trim();
    (!t.is_empty()).then_some(t)
}

/// Name, else handle, else first phone, else first email, else "Unknown"; best of all given records.
fn title_of_records(records: &[&Record]) -> String {
    let name = records
        .iter()
        .find_map(|r| r.display_name.as_deref().and_then(non_empty));
    let handle = || {
        records
            .iter()
            .find_map(|r| r.handle.as_deref().and_then(non_empty))
    };
    let phone = || {
        records
            .iter()
            .find_map(|r| r.phones.iter().find_map(|p| non_empty(p)))
    };
    let email = || {
        records
            .iter()
            .find_map(|r| r.emails.iter().find_map(|e| non_empty(e)))
    };
    name.or_else(handle)
        .or_else(phone)
        .or_else(email)
        .unwrap_or("Unknown")
        .to_string()
}

fn node_title(g: &Graph, n: &NodeId) -> String {
    title_of_records(&g.records_of(n))
}

pub fn card_title(c: &Card, g: &Graph) -> String {
    match c {
        Card::Node { node, .. } => node_title(g, node),
        Card::Merge(m) => m
            .nodes
            .first()
            .map_or_else(|| "Unknown".to_string(), |n| node_title(g, n)),
        Card::Verification { kind, records, .. } => {
            if let VerificationKind::MassDisappearance { count, .. } = kind {
                return format!("{count} contacts");
            }
            match records.first().and_then(|r| g.record(r)) {
                Some(r) => title_of_records(&[r]),
                None => "Unknown".to_string(),
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::{AccountRef, Network};

    pub(crate) fn blank(source: Source, id: &str) -> Record {
        Record {
            id: RecordId(id.into()),
            source,
            native_id: id.into(),
            handle: None,
            display_name: None,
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
    fn acct() -> AccountRef {
        AccountRef {
            id: "a".into(),
            display: "Phone".into(),
            read_only: false,
            also_in: String::new(),
        }
    }
    fn now() -> Timestamp {
        Timestamp(1_800_000_000)
    }

    #[test]
    fn suspected_bot_classified_as_bot() {
        let mut g = Graph::default();
        let mut r = blank(Source::Network(Network::X), "x:1");
        r.account_created = Some(Timestamp(now().0 - 86_400 * 5));
        r.default_avatar = true;
        r.mutuals = 0;
        let n = g.insert_record(r);
        assert_eq!(classify_node(&g, &n, now()), CardKind::Bot);
    }
    #[test]
    fn non_bot_maps_freshness() {
        let mut g = Graph::default();
        let n = g.insert_record(blank(Source::Contacts(acct()), "c1"));
        assert_eq!(classify_node(&g, &n, now()), CardKind::Unclear);
        let mut r = blank(Source::Network(Network::Telegram), "t1");
        r.last_interaction = Some(Timestamp(now().0 - 86_400 * 10));
        let n2 = g.insert_record(r);
        assert_eq!(classify_node(&g, &n2, now()), CardKind::Fresh);
        let mut r = blank(Source::Network(Network::Telegram), "t2");
        r.last_interaction = Some(Timestamp(now().0 - 86_400 * 800));
        r.mutuals = 1;
        let n3 = g.insert_record(r);
        assert_eq!(classify_node(&g, &n3, now()), CardKind::Stale);
    }
    #[test]
    fn nameless_contact_uses_number_as_title() {
        let mut g = Graph::default();
        let mut r = blank(Source::Contacts(acct()), "contacts:nameless");
        r.phones = vec!["+1 (555) 010-4290".into()];
        let n = g.insert_record(r);
        let c = Card::Node {
            node: n,
            kind: CardKind::Unclear,
        };
        assert_eq!(card_title(&c, &g), "+1 (555) 010-4290");
    }
    #[test]
    fn title_prefers_name_then_handle_then_phone_then_email_then_unknown() {
        let mut g = Graph::default();
        let mut a = blank(Source::Network(Network::X), "a");
        a.display_name = Some("  ".into());
        a.handle = Some("@ann".into());
        a.emails = vec!["a@x.org".into()];
        let na = g.insert_record(a);
        let mut b = blank(Source::Contacts(acct()), "b");
        b.display_name = Some(" Ann Lee ".into());
        let nb = g.insert_record(b);
        let mut e = blank(Source::Contacts(acct()), "e");
        e.emails = vec!["e@x.org".into()];
        let ne = g.insert_record(e);
        let nu = g.insert_record(blank(Source::Contacts(acct()), "u"));
        fn t(g: &Graph, n: &NodeId) -> String {
            card_title(
                &Card::Node {
                    node: n.clone(),
                    kind: CardKind::Fresh,
                },
                g,
            )
        }
        assert_eq!(t(&g, &na), "@ann");
        assert_eq!(t(&g, &nb), "Ann Lee");
        assert_eq!(t(&g, &ne), "e@x.org");
        assert_eq!(t(&g, &nu), "Unknown");
        let m = g.merge(&[na, nb]);
        assert_eq!(t(&g, &m), "Ann Lee");
    }
    #[test]
    fn verification_titles() {
        let mut g = Graph::default();
        let mut r = blank(Source::Contacts(acct()), "r1");
        r.display_name = Some("Rosa".into());
        g.insert_record(r);
        let c = Card::Verification {
            kind: VerificationKind::Reappeared,
            records: vec![RecordId("r1".into())],
            at: now(),
        };
        assert_eq!(card_title(&c, &g), "Rosa");
        let m = Card::Verification {
            kind: VerificationKind::MassDisappearance {
                source: Source::Network(Network::X),
                count: 42,
            },
            records: vec![],
            at: now(),
        };
        assert_eq!(card_title(&m, &g), "42 contacts");
    }
    #[test]
    fn verification_key_is_stable_and_order_independent() {
        let mk = |ids: &[&str], kind: VerificationKind| Card::Verification {
            kind,
            records: ids.iter().map(|s| RecordId((*s).into())).collect(),
            at: now(),
        };
        let a = card_ref(&mk(&["b", "a"], VerificationKind::Reappeared));
        let b = card_ref(&mk(&["a", "b"], VerificationKind::Reappeared));
        let c = card_ref(&mk(&["a", "b"], VerificationKind::ConflictingEdit));
        assert_eq!(a, b);
        assert_ne!(a, c);
        match a {
            CardRef::Verification(h) => assert_eq!(h.len(), 64),
            _ => panic!("expected verification ref"),
        }
    }
    #[test]
    fn node_and_merge_refs() {
        let n = NodeId("n1".into());
        assert_eq!(
            card_ref(&Card::Node {
                node: n.clone(),
                kind: CardKind::Fresh
            }),
            CardRef::Node(n.clone())
        );
        let s = MergeSuggestion {
            nodes: vec![n.clone(), NodeId("n2".into())],
            evidence: vec![],
            phone_nodes: 0,
            email_nodes: 0,
            photo_nodes: 0,
        };
        assert_eq!(
            card_ref(&Card::Merge(s.clone())),
            CardRef::Merge(s.nodes.clone())
        );
    }
}

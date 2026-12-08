//! Cards the swipe deck shows, their stable keys, and their titles.

use crate::graph::Graph;
use crate::model::{Network, NodeId, Record, RecordId, Source};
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

/// Stable key the decision log uses to refer to a card. A verification key
/// hashes a fixed kind tag, the source's stable id (mass disappearance only),
/// the occurrence time and the sorted record ids, so each new occurrence of a
/// situation (a restored contact disappearing again) is a new card.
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
        Card::Verification { kind, records, at } => {
            let mut ids: Vec<&str> = records.iter().map(|r| r.0.as_str()).collect();
            ids.sort_unstable();
            let (tag, source) = verification_identity(kind);
            let mut input = format!("verification/v1\n{tag}\n{source}\n{}", at.0);
            for id in ids {
                input.push('\n');
                input.push_str(id);
            }
            let digest = Sha256::digest(input.as_bytes());
            CardRef::Verification(digest.iter().map(|b| format!("{b:02x}")).collect())
        }
    }
}

/// The stable parts of a verification kind: a fixed tag and, for a mass
/// disappearance, the source's stable id. Display copy (account names,
/// "also in" text), counts and context such as `decided_keep_at` are left out,
/// so renaming an account never orphans a decision.
fn verification_identity(kind: &VerificationKind) -> (&'static str, String) {
    match kind {
        VerificationKind::Disappeared { .. } => ("disappeared", String::new()),
        VerificationKind::Reappeared => ("reappeared", String::new()),
        VerificationKind::ConflictingEdit => ("conflicting-edit", String::new()),
        VerificationKind::MassDisappearance { source, .. } => (
            "mass-disappearance",
            match source {
                Source::Contacts(a) => format!("contacts:{}", a.id),
                Source::Network(n) => format!("network:{}", network_key(*n)),
            },
        ),
    }
}

/// Persisted in verification keys and used as the network's stable name
/// across the FFI: never change these strings.
pub fn network_key(n: Network) -> &'static str {
    match n {
        Network::Telegram => "telegram",
        Network::Bluesky => "bluesky",
        Network::Mastodon => "mastodon",
        Network::Discord => "discord",
        Network::X => "x",
        Network::LinkedIn => "linkedin",
        Network::Reddit => "reddit",
        Network::TikTok => "tiktok",
        Network::Facebook => "facebook",
        Network::Instagram => "instagram",
        Network::Snapchat => "snapchat",
        Network::WhatsApp => "whatsapp",
    }
}

/// The network a [`network_key`] names; `None` for any other string.
pub fn network_from_key(key: &str) -> Option<Network> {
    Some(match key {
        "telegram" => Network::Telegram,
        "bluesky" => Network::Bluesky,
        "mastodon" => Network::Mastodon,
        "discord" => Network::Discord,
        "x" => Network::X,
        "linkedin" => Network::LinkedIn,
        "reddit" => Network::Reddit,
        "tiktok" => Network::TikTok,
        "facebook" => Network::Facebook,
        "instagram" => Network::Instagram,
        "snapchat" => Network::Snapchat,
        "whatsapp" => Network::WhatsApp,
        _ => return None,
    })
}

/// True when two verification cards report the same situation for the same
/// records, whatever occurrence (`at`) each belongs to.
pub fn same_verification(a: &Card, b: &Card) -> bool {
    match (a, b) {
        (
            Card::Verification {
                kind: ka,
                records: ra,
                ..
            },
            Card::Verification {
                kind: kb,
                records: rb,
                ..
            },
        ) => {
            let sorted = |r: &[RecordId]| {
                let mut v = r.to_vec();
                v.sort();
                v
            };
            verification_identity(ka) == verification_identity(kb) && sorted(ra) == sorted(rb)
        }
        _ => false,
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
        let m = g.merge(&[na, nb]).unwrap();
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
    fn vref(c: &Card) -> String {
        match card_ref(c) {
            CardRef::Verification(h) => h,
            other => panic!("expected verification ref, got {other:?}"),
        }
    }
    #[test]
    fn verification_key_golden_vectors() {
        // sha256("verification/v1\nreappeared\n\n1800000000\na\nb")
        let c = Card::Verification {
            kind: VerificationKind::Reappeared,
            records: vec![RecordId("b".into()), RecordId("a".into())],
            at: now(),
        };
        assert_eq!(
            vref(&c),
            "3dcd98219617c77b92ebb5dda126c55abdf85fa7d1d31560cbd1475af6993b3f"
        );
        // sha256("verification/v1\nmass-disappearance\ncontacts:g\n1800000000\na")
        let m = Card::Verification {
            kind: VerificationKind::MassDisappearance {
                source: Source::Contacts(AccountRef {
                    id: "g".into(),
                    display: "Google".into(),
                    read_only: false,
                    also_in: String::new(),
                }),
                count: 1,
            },
            records: vec![RecordId("a".into())],
            at: now(),
        };
        assert_eq!(
            vref(&m),
            "a9bc356b957826484c22cdfad045e3ff44eb3c3dd634ce79693a1bc82892b00f"
        );
    }
    #[test]
    fn verification_key_golden_vector_for_a_network_source() {
        // sha256("verification/v1\nmass-disappearance\nnetwork:mastodon\n1800000000\na")
        let m = Card::Verification {
            kind: VerificationKind::MassDisappearance {
                source: Source::Network(Network::Mastodon),
                count: 1,
            },
            records: vec![RecordId("a".into())],
            at: now(),
        };
        assert_eq!(
            vref(&m),
            "f14bb4f211d8e5055e38a37f4ca0317699770a73c9f03b2d0ba09497ecfe0fd6"
        );
    }
    /// Ruling R4: every network key parses back to its network; an unknown key is none.
    #[test]
    fn network_key_round_trips_over_all_variants() {
        // Exhaustive: a new variant fails to compile here until it is listed.
        fn listed(n: Network) -> bool {
            match n {
                Network::Telegram
                | Network::Bluesky
                | Network::Mastodon
                | Network::Discord
                | Network::X
                | Network::LinkedIn
                | Network::Reddit
                | Network::TikTok
                | Network::Facebook
                | Network::Instagram
                | Network::Snapchat
                | Network::WhatsApp => true,
            }
        }
        let all = [
            Network::Telegram,
            Network::Bluesky,
            Network::Mastodon,
            Network::Discord,
            Network::X,
            Network::LinkedIn,
            Network::Reddit,
            Network::TikTok,
            Network::Facebook,
            Network::Instagram,
            Network::Snapchat,
            Network::WhatsApp,
        ];
        for n in all {
            assert!(listed(n));
            assert_eq!(network_from_key(network_key(n)), Some(n), "{n:?}");
        }
        assert_eq!(network_from_key("X"), None);
        assert_eq!(network_from_key("myspace"), None);
    }
    #[test]
    fn network_keys_are_distinct() {
        let all = [
            Network::Telegram,
            Network::Bluesky,
            Network::Mastodon,
            Network::Discord,
            Network::X,
            Network::LinkedIn,
            Network::Reddit,
            Network::TikTok,
            Network::Facebook,
            Network::Instagram,
            Network::Snapchat,
            Network::WhatsApp,
        ];
        let keys: std::collections::BTreeSet<&str> = all.iter().map(|n| network_key(*n)).collect();
        assert_eq!(keys.len(), all.len());
    }
    #[test]
    fn verification_key_ignores_display_copy_and_tracks_occurrence() {
        let mass = |display: &str, also_in: &str, count: usize, at: Timestamp| Card::Verification {
            kind: VerificationKind::MassDisappearance {
                source: Source::Contacts(AccountRef {
                    id: "g".into(),
                    display: display.into(),
                    read_only: false,
                    also_in: also_in.into(),
                }),
                count,
            },
            records: vec![RecordId("a".into())],
            at,
        };
        assert_eq!(
            vref(&mass("Google", "", 1, now())),
            vref(&mass("Google (personal)", "Also in Gmail", 1, now()))
        );
        assert_ne!(
            vref(&mass("Google", "", 1, now())),
            vref(&mass("Google", "", 1, now().plus_secs(1)))
        );
        let dis = |keep: Option<Timestamp>, at: Timestamp| Card::Verification {
            kind: VerificationKind::Disappeared {
                decided_keep_at: keep,
            },
            records: vec![RecordId("a".into())],
            at,
        };
        assert_eq!(vref(&dis(None, now())), vref(&dis(Some(now()), now())));
        assert_ne!(
            vref(&dis(None, now())),
            vref(&dis(None, now().plus_secs(60)))
        );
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

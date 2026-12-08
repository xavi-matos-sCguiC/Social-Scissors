//! The exact text on each swipe direction.

use super::cards::{Card, VerificationKind};
use crate::graph::Graph;
use crate::model::{NodeId, Source};
use crate::signals::duplicates::MergeSuggestion;

#[derive(Debug, Clone, PartialEq)]
pub struct DirectionLabels {
    pub left: String,
    pub right: String,
    pub up: String,
    pub down: String,
    pub down_sub: String,
    /// A fifth choice, shown as a button under the swipe directions; only a
    /// mass-disappearance card has one.
    pub review_one_by_one: Option<String>,
}

fn source_name(s: &Source) -> &'static str {
    match s {
        Source::Contacts(_) => "Contacts",
        Source::Network(n) => n.display(),
    }
}

/// Where a record lives, as a person's row on a card shows it:
/// "Contacts \u{b7} iCloud" for an address-book contact, the network's name otherwise.
pub fn source_label(s: &Source) -> String {
    match s {
        Source::Contacts(a) => format!("Contacts \u{b7} {}", a.display),
        Source::Network(n) => n.display().to_string(),
    }
}

/// The network a node lives in: its first non-Contacts record, else "Contacts".
fn node_network(g: &Graph, n: &NodeId) -> &'static str {
    g.records_of(n)
        .iter()
        .find_map(|r| match &r.source {
            Source::Network(net) => Some(net.display()),
            Source::Contacts(_) => None,
        })
        .unwrap_or("Contacts")
}

fn is_group(g: &Graph, n: &NodeId) -> bool {
    let records = g.records_of(n);
    !records.is_empty() && records.iter().all(|r| r.is_group)
}

fn make(left: &str, right: &str, down: String, down_sub: String) -> DirectionLabels {
    DirectionLabels {
        left: left.into(),
        right: right.into(),
        up: "Later".into(),
        down,
        down_sub,
        review_one_by_one: None,
    }
}

fn check_in(source: &str) -> (String, String) {
    (
        format!("Check in {source}"),
        format!("opens {source}, then resolve later"),
    )
}

fn merge_subtitle(m: &MergeSuggestion, g: &Graph) -> String {
    let mut names: Vec<&'static str> = vec![];
    for n in &m.nodes {
        for r in g.records_of(n) {
            let name = source_name(&r.source);
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    match names.as_slice() {
        [] => "opens both in Contacts, then resolve later".to_string(),
        [a] if m.nodes.len() == 2 => format!("opens both in {a}, then resolve later"),
        [a] => format!("opens all in {a}, then resolve later"),
        [a, b, ..] => format!("opens {a} and {b}, then resolve later"),
    }
}

pub fn labels(c: &Card, g: &Graph) -> DirectionLabels {
    match c {
        Card::Node { node, .. } => {
            let (down, sub) = check_in(node_network(g, node));
            let left = if is_group(g, node) { "Leave" } else { "Cut" };
            make(left, "Keep", down, sub)
        }
        Card::Merge(m) => make(
            "Different people",
            "Same person \u{b7} merge",
            "Compare profiles".into(),
            merge_subtitle(m, g),
        ),
        Card::Verification { kind, records, .. } => {
            let source = match kind {
                VerificationKind::MassDisappearance { source, .. } => source_name(source),
                _ => records
                    .first()
                    .and_then(|r| g.record(r))
                    .map_or("Contacts", |r| source_name(&r.source)),
            };
            let (down, sub) = check_in(source);
            match kind {
                VerificationKind::Disappeared { .. } => make("Let go", "Restore", down, sub),
                VerificationKind::MassDisappearance { .. } => DirectionLabels {
                    review_one_by_one: Some("Review one by one".into()),
                    ..make("Let go", "Restore", down, sub)
                },
                VerificationKind::Reappeared => make("Cut again", "Keep", down, sub),
                VerificationKind::ConflictingEdit => {
                    make("Separate", "Keep both", "Compare".into(), sub)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deck::cards::tests::blank;
    use crate::deck::cards::{CardKind, VerificationKind};
    use crate::model::{AccountRef, Network, NodeId, RecordId, Source};
    use crate::signals::duplicates::MergeSuggestion;
    use crate::time::Timestamp;

    fn acct() -> AccountRef {
        AccountRef {
            id: "a".into(),
            display: "Phone".into(),
            read_only: false,
            also_in: String::new(),
        }
    }
    fn node_card(g: &mut Graph, source: Source, id: &str, group: bool) -> Card {
        let mut r = blank(source, id);
        r.is_group = group;
        let node = g.insert_record(r);
        Card::Node {
            node,
            kind: CardKind::Fresh,
        }
    }
    fn merge_of(g: &Graph, nodes: Vec<NodeId>) -> Card {
        let _ = g;
        Card::Merge(MergeSuggestion {
            nodes,
            evidence: vec![],
            phone_nodes: 0,
            email_nodes: 0,
            photo_nodes: 0,
        })
    }
    fn ver(kind: VerificationKind, id: &str) -> Card {
        Card::Verification {
            kind,
            records: vec![RecordId(id.into())],
            at: Timestamp(0),
        }
    }
    fn s(l: &DirectionLabels) -> (&str, &str, &str, &str, &str) {
        (&l.left, &l.right, &l.up, &l.down, &l.down_sub)
    }

    #[test]
    fn source_labels() {
        assert_eq!(
            source_label(&Source::Contacts(acct())),
            "Contacts \u{b7} Phone"
        );
        assert_eq!(
            source_label(&Source::Network(Network::LinkedIn)),
            "LinkedIn"
        );
    }
    #[test]
    fn person_labels() {
        let mut g = Graph::default();
        let c = node_card(&mut g, Source::Network(Network::Instagram), "ig:1", false);
        assert_eq!(
            s(&labels(&c, &g)),
            (
                "Cut",
                "Keep",
                "Later",
                "Check in Instagram",
                "opens Instagram, then resolve later"
            )
        );
    }
    #[test]
    fn contact_person_uses_contacts_and_merged_prefers_network() {
        let mut g = Graph::default();
        let c = node_card(&mut g, Source::Contacts(acct()), "c1", false);
        assert_eq!(labels(&c, &g).down, "Check in Contacts");
        let a = g.insert_record(blank(Source::Contacts(acct()), "c2"));
        let b = g.insert_record(blank(Source::Network(Network::Telegram), "t2"));
        let m = g.merge(&[a, b]).unwrap();
        let c = Card::Node {
            node: m,
            kind: CardKind::Fresh,
        };
        assert_eq!(labels(&c, &g).down, "Check in Telegram");
    }
    #[test]
    fn group_left_is_leave() {
        let mut g = Graph::default();
        let c = node_card(&mut g, Source::Network(Network::WhatsApp), "wa:g", true);
        let l = labels(&c, &g);
        assert_eq!((l.left.as_str(), l.right.as_str()), ("Leave", "Keep"));
        assert_eq!(l.down, "Check in WhatsApp");
    }
    #[test]
    fn merge_three_same_source_subtitle() {
        let mut g = Graph::default();
        let ns: Vec<NodeId> = (0..3)
            .map(|i| g.insert_record(blank(Source::Contacts(acct()), &format!("c{i}"))))
            .collect();
        let l = labels(&merge_of(&g, ns), &g);
        assert_eq!(l.down_sub, "opens all in Contacts, then resolve later");
        assert_eq!(
            (l.left.as_str(), l.up.as_str(), l.down.as_str()),
            ("Different people", "Later", "Compare profiles")
        );
    }
    #[test]
    fn merge_two_same_source_and_mixed() {
        let mut g = Graph::default();
        let a = g.insert_record(blank(Source::Network(Network::X), "x1"));
        let b = g.insert_record(blank(Source::Network(Network::X), "x2"));
        let c = g.insert_record(blank(Source::Contacts(acct()), "c1"));
        let l = labels(&merge_of(&g, vec![a.clone(), b.clone()]), &g);
        assert_eq!(l.down_sub, "opens both in X, then resolve later");
        assert_eq!(l.right, "Same person · merge");
        let l = labels(&merge_of(&g, vec![a, b, c]), &g);
        assert_eq!(l.down_sub, "opens X and Contacts, then resolve later");
    }
    #[test]
    fn disappeared_offers_restore() {
        let mut g = Graph::default();
        g.insert_record(blank(Source::Network(Network::Mastodon), "m1"));
        let c = ver(
            VerificationKind::Disappeared {
                decided_keep_at: None,
            },
            "m1",
        );
        let l = labels(&c, &g);
        assert_eq!(
            s(&l),
            (
                "Let go",
                "Restore",
                "Later",
                "Check in Mastodon",
                "opens Mastodon, then resolve later"
            )
        );
    }
    #[test]
    fn mass_disappearance_uses_kind_source() {
        let g = Graph::default();
        let c = Card::Verification {
            kind: VerificationKind::MassDisappearance {
                source: Source::Network(Network::Bluesky),
                count: 30,
            },
            records: vec![],
            at: Timestamp(0),
        };
        let l = labels(&c, &g);
        assert_eq!((l.left.as_str(), l.right.as_str()), ("Let go", "Restore"));
        assert_eq!(l.down, "Check in Bluesky");
    }
    #[test]
    fn reappeared_and_conflicting_edit() {
        let mut g = Graph::default();
        g.insert_record(blank(Source::Contacts(acct()), "c1"));
        let l = labels(&ver(VerificationKind::Reappeared, "c1"), &g);
        assert_eq!((l.left.as_str(), l.right.as_str()), ("Cut again", "Keep"));
        assert_eq!(l.down_sub, "opens Contacts, then resolve later");
        let l = labels(&ver(VerificationKind::ConflictingEdit, "c1"), &g);
        assert_eq!(
            s(&l),
            (
                "Separate",
                "Keep both",
                "Later",
                "Compare",
                "opens Contacts, then resolve later"
            )
        );
    }
}

//! Duplicate detection: people who appear as several records become one merge suggestion.

use crate::config::{DUP_MIN_SHARED_MUTUALS, MAX_MERGE_GROUP, NAME_SIMILARITY};
use crate::graph::Graph;
use crate::model::NodeId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DupEvidence {
    SamePhone,
    SameEmail,
    SamePhoto,
    SimilarName(f64),
    SharedMutuals(u32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeSuggestion {
    /// Two or more nodes, sorted: a stable identity for the suggestion.
    pub nodes: Vec<NodeId>,
    pub evidence: Vec<DupEvidence>,
    /// How many of `nodes` share the most widely shared phone number.
    pub phone_nodes: usize,
    /// How many of `nodes` share the most widely shared email address.
    pub email_nodes: usize,
    /// How many of `nodes` share the most widely shared (non-default) photo.
    pub photo_nodes: usize,
}

/// Digits-only E.164 without the `+`; `None` unless 7 to 15 digits remain.
pub fn normalize_phone(raw: &str, default_country: &str) -> Option<String> {
    let international = raw.trim_start().starts_with('+');
    let mut digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if !(7..=15).contains(&digits.len()) {
        return None;
    }
    if !international && !digits.starts_with(default_country) && digits.len() == 10 {
        digits.insert_str(0, default_country);
    }
    Some(digits)
}

pub fn normalize_email(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// Everything the matcher needs to know about one person node.
struct NodeInfo {
    phones: BTreeSet<String>,
    emails: BTreeSet<String>,
    photos: BTreeSet<u64>,
    names: Vec<String>,
    mutuals: u32,
}

struct PairEvidence {
    phone: bool,
    email: bool,
    photo: bool,
    name: Option<f64>,
    mutuals: Option<u32>,
}

impl PairEvidence {
    fn linked(&self) -> bool {
        self.phone || self.email || (self.photo && self.name.is_some()) || self.mutuals.is_some()
    }
    /// How strongly the pair points at one person: shared numbers and
    /// addresses count most, then photo, then name and mutuals.
    fn strength(&self) -> u32 {
        4 * u32::from(self.phone)
            + 4 * u32::from(self.email)
            + 2 * u32::from(self.photo)
            + u32::from(self.name.is_some())
            + u32::from(self.mutuals.is_some())
    }
}

fn pair_evidence(a: &NodeInfo, b: &NodeInfo) -> PairEvidence {
    let mut best = 0.0_f64;
    for x in &a.names {
        for y in &b.names {
            best = best.max(strsim::jaro_winkler(x, y));
        }
    }
    let name = (best >= NAME_SIMILARITY).then_some(best);
    let min_mutuals = a.mutuals.min(b.mutuals);
    PairEvidence {
        phone: !a.phones.is_disjoint(&b.phones),
        email: !a.emails.is_disjoint(&b.emails),
        photo: !a.photos.is_disjoint(&b.photos),
        name,
        mutuals: (name.is_some() && min_mutuals >= DUP_MIN_SHARED_MUTUALS).then_some(min_mutuals),
    }
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Largest number of the given nodes that hold the same value.
fn most_shared<T: Ord + Clone>(sets: &[&BTreeSet<T>]) -> usize {
    let mut counts: BTreeMap<&T, usize> = BTreeMap::new();
    for set in sets {
        for v in set.iter() {
            *counts.entry(v).or_default() += 1;
        }
    }
    counts.values().copied().max().unwrap_or(0)
}

pub fn find_merge_suggestions(
    g: &Graph,
    default_country: &str,
    dismissed: &BTreeSet<Vec<NodeId>>,
) -> Vec<MergeSuggestion> {
    find_merge_suggestions_excluding(g, default_country, dismissed, &BTreeSet::new())
}

/// Like `find_merge_suggestions`, but `excluded` nodes (people already
/// decided on) take no part: a merge would hand their decision to the others.
pub fn find_merge_suggestions_excluding(
    g: &Graph,
    default_country: &str,
    dismissed: &BTreeSet<Vec<NodeId>>,
    excluded: &BTreeSet<NodeId>,
) -> Vec<MergeSuggestion> {
    // Gather per-node facts, skipping groups entirely.
    let mut infos: BTreeMap<NodeId, NodeInfo> = BTreeMap::new();
    for r in g.all_records().filter(|r| !r.is_group) {
        let Some(n) = g.node_of(&r.id) else { continue };
        if excluded.contains(n) {
            continue;
        }
        let info = infos.entry(n.clone()).or_insert_with(|| NodeInfo {
            phones: BTreeSet::new(),
            emails: BTreeSet::new(),
            photos: BTreeSet::new(),
            names: vec![],
            mutuals: 0,
        });
        info.phones.extend(
            r.phones
                .iter()
                .filter_map(|p| normalize_phone(p, default_country)),
        );
        info.emails.extend(
            r.emails
                .iter()
                .map(|e| normalize_email(e))
                .filter(|e| !e.is_empty()),
        );
        if let (Some(h), false) = (r.photo_hash, r.default_avatar) {
            info.photos.insert(h);
        }
        let name = [r.display_name.as_deref(), r.handle.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|n| !n.is_empty());
        if let Some(name) = name {
            info.names.push(name.to_lowercase());
        }
        info.mutuals = info.mutuals.max(r.mutuals);
    }
    let ids: Vec<&NodeId> = infos.keys().collect();
    let list: Vec<&NodeInfo> = infos.values().collect();

    // Candidate pairs: shared phone/email/photo, or both nodes with enough mutuals.
    let mut candidates: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut add_group = |members: &[usize]| {
        for (k, &i) in members.iter().enumerate() {
            for &j in &members[k + 1..] {
                candidates.insert((i, j));
            }
        }
    };
    let mut by_phone: BTreeMap<&String, Vec<usize>> = BTreeMap::new();
    let mut by_email: BTreeMap<&String, Vec<usize>> = BTreeMap::new();
    let mut by_photo: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (i, n) in list.iter().enumerate() {
        n.phones
            .iter()
            .for_each(|p| by_phone.entry(p).or_default().push(i));
        n.emails
            .iter()
            .for_each(|e| by_email.entry(e).or_default().push(i));
        n.photos
            .iter()
            .for_each(|p| by_photo.entry(*p).or_default().push(i));
    }
    for members in by_phone
        .values()
        .chain(by_email.values())
        .chain(by_photo.values())
    {
        add_group(members);
    }
    let with_mutuals: Vec<usize> = (0..list.len())
        .filter(|&i| list[i].mutuals >= DUP_MIN_SHARED_MUTUALS && !list[i].names.is_empty())
        .collect();
    add_group(&with_mutuals);

    // Link nodes, keeping each linked pair's evidence.
    let mut parent: Vec<usize> = (0..list.len()).collect();
    let mut pairs: Vec<(usize, usize, PairEvidence)> = vec![];
    for (i, j) in candidates {
        let ev = pair_evidence(list[i], list[j]);
        if ev.linked() {
            let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
            parent[rj.max(ri)] = rj.min(ri);
            pairs.push((i, j, ev));
        }
    }
    let mut components: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..list.len() {
        let root = find(&mut parent, i);
        components.entry(root).or_default().push(i);
    }
    let mut by_root: BTreeMap<usize, Vec<(usize, usize, &PairEvidence)>> = BTreeMap::new();
    for (i, j, ev) in &pairs {
        by_root
            .entry(find(&mut parent, *i))
            .or_default()
            .push((*i, *j, ev));
    }

    let build = |members: &[usize], evs: &[&PairEvidence]| -> MergeSuggestion {
        let nodes: Vec<NodeId> = members.iter().map(|&i| ids[i].clone()).collect();
        let (mut phone, mut email, mut photo) = (false, false, false);
        let mut name: Option<f64> = None;
        let mut mutuals: Option<u32> = None;
        for ev in evs {
            phone |= ev.phone;
            email |= ev.email;
            photo |= ev.photo;
            name = match (name, ev.name) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            mutuals = match (mutuals, ev.mutuals) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        let mut evidence = vec![];
        if phone {
            evidence.push(DupEvidence::SamePhone);
        }
        if email {
            evidence.push(DupEvidence::SameEmail);
        }
        if photo {
            evidence.push(DupEvidence::SamePhoto);
        }
        if let Some(n) = name {
            evidence.push(DupEvidence::SimilarName(n));
        }
        if let Some(m) = mutuals {
            evidence.push(DupEvidence::SharedMutuals(m));
        }
        let phones: Vec<_> = members.iter().map(|&i| &list[i].phones).collect();
        let emails: Vec<_> = members.iter().map(|&i| &list[i].emails).collect();
        let photos: Vec<_> = members.iter().map(|&i| &list[i].photos).collect();
        MergeSuggestion {
            nodes,
            evidence,
            phone_nodes: most_shared(&phones),
            email_nodes: most_shared(&emails),
            photo_nodes: most_shared(&photos),
        }
    };

    let mut out = vec![];
    for (root, members) in components {
        if members.len() < 2 {
            continue;
        }
        let in_component = by_root.remove(&root).unwrap_or_default();
        if members.len() <= MAX_MERGE_GROUP {
            let nodes: Vec<NodeId> = members.iter().map(|&i| ids[i].clone()).collect();
            if dismissed.contains(&nodes) {
                continue;
            }
            let evs: Vec<&PairEvidence> = in_component.iter().map(|(_, _, e)| *e).collect();
            out.push(build(&members, &evs));
            continue;
        }
        // Too big to be one person's accounts: offer the strongest pairs,
        // each node in at most one of them.
        let mut ranked = in_component;
        ranked.sort_by(|a, b| {
            b.2.strength()
                .cmp(&a.2.strength())
                .then((a.0, a.1).cmp(&(b.0, b.1)))
        });
        let mut used: BTreeSet<usize> = BTreeSet::new();
        for (i, j, ev) in ranked {
            if used.contains(&i) || used.contains(&j) {
                continue;
            }
            if dismissed.contains(&vec![ids[i].clone(), ids[j].clone()]) {
                continue;
            }
            used.extend([i, j]);
            out.push(build(&[i, j], &[ev]));
        }
    }
    out.sort_by(|a, b| a.nodes.cmp(&b.nodes));
    out
}

/// Plain-language reason shown on the merge card.
pub fn evidence_text(s: &MergeSuggestion) -> String {
    let n = s.nodes.len();
    let two = n == 2;
    let shared = |what: &str, k: usize| -> String {
        if k >= n {
            if n == 3 {
                format!("{what} in all three")
            } else {
                format!("{what} in all {n}")
            }
        } else {
            format!("{what} in {k} of {n}")
        }
    };
    let mut parts: Vec<String> = vec![];
    for e in &s.evidence {
        parts.push(match e {
            DupEvidence::SamePhone if two => "Same phone number on both accounts".into(),
            DupEvidence::SamePhone => shared("Same mobile number", s.phone_nodes),
            DupEvidence::SameEmail if two => "Same email on both accounts".into(),
            DupEvidence::SameEmail => shared("Same email", s.email_nodes),
            DupEvidence::SamePhoto if two => "same photo".into(),
            DupEvidence::SamePhoto => match s.photo_nodes {
                2 => "same photo in two".into(),
                k => format!("same photo in {k}"),
            },
            DupEvidence::SimilarName(_) => "similar name".into(),
            DupEvidence::SharedMutuals(m) => format!("{m} people in common"),
        });
    }
    let mut text = parts.join(" · ");
    if let Some(first) = text.chars().next() {
        let upper: String = first.to_uppercase().collect();
        text.replace_range(..first.len_utf8(), &upper);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountRef, Network, Record, RecordId, Source};

    fn acct(id: &str) -> Source {
        Source::Contacts(AccountRef {
            id: id.into(),
            display: id.into(),
            read_only: false,
            also_in: String::new(),
        })
    }
    fn rec(id: &str, source: Source, name: &str) -> Record {
        Record {
            id: RecordId(id.into()),
            source,
            native_id: id.into(),
            handle: None,
            display_name: Some(name.into()),
            phones: vec![],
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
    fn two_same_phone() -> Graph {
        let mut g = Graph::default();
        let mut a = rec("a", acct("icloud"), "Rosa Medina");
        a.phones = vec!["+1 (555) 013-7781".into()];
        a.photo_hash = Some(7);
        let mut b = rec("b", acct("google"), "R. Medina");
        b.phones = vec!["555-013-7781".into()];
        b.photo_hash = Some(7);
        g.insert_record(a);
        g.insert_record(b);
        g
    }
    fn rosa_three() -> Graph {
        let mut g = Graph::default();
        for (id, src, ph, name) in [
            ("a", acct("icloud"), "5550137781", "Rosa"),
            ("b", acct("google"), "+15550137781", "Mamá"),
            ("c", acct("exchange"), "(555) 013-7781", "R. Medina"),
        ] {
            let mut r = rec(id, src, name);
            r.phones = vec![ph.into()];
            if id != "c" {
                r.photo_hash = Some(9);
            }
            g.insert_record(r);
        }
        g
    }
    fn nid(n: &str) -> NodeId {
        NodeId(n.into())
    }
    fn sug(n: usize, ev: Vec<DupEvidence>, phone: usize, photo: usize) -> MergeSuggestion {
        MergeSuggestion {
            nodes: (0..n).map(|i| nid(&format!("n{i}"))).collect(),
            evidence: ev,
            phone_nodes: phone,
            email_nodes: 0,
            photo_nodes: photo,
        }
    }

    #[test]
    fn phones_match_across_formats() {
        assert_eq!(
            normalize_phone("+1 (555) 013-7781", "1"),
            Some("15550137781".into())
        );
        assert_eq!(
            normalize_phone("555-013-7781", "1"),
            Some("15550137781".into())
        );
        assert_eq!(
            normalize_phone("15550137781", "1"),
            Some("15550137781".into())
        );
        assert_eq!(normalize_phone("ext. 12", "1"), None);
    }
    #[test]
    fn phone_length_limits_and_plus() {
        assert_eq!(normalize_phone("123456", "1"), None);
        assert_eq!(normalize_phone("1234567", "1"), Some("1234567".into()));
        assert_eq!(
            normalize_phone("+34 612 345 678", "1"),
            Some("34612345678".into())
        );
        assert_eq!(
            normalize_phone("+5551234567", "1"),
            Some("5551234567".into())
        );
        assert_eq!(normalize_phone("1234567890123456", "1"), None);
    }
    #[test]
    fn emails_normalize() {
        assert_eq!(normalize_email("  Rosa@Example.COM "), "rosa@example.com");
    }
    #[test]
    fn same_phone_in_two_accounts_suggests_merge() {
        let s = find_merge_suggestions(&two_same_phone(), "1", &Default::default());
        assert_eq!(s.len(), 1);
        assert!(s[0].evidence.contains(&DupEvidence::SamePhone));
        assert!(s[0].evidence.contains(&DupEvidence::SamePhoto));
    }
    #[test]
    fn three_accounts_form_one_suggestion() {
        let s = find_merge_suggestions(&rosa_three(), "1", &Default::default());
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].nodes.len(), 3);
        assert_eq!((s[0].phone_nodes, s[0].photo_nodes), (3, 2));
        assert_eq!(
            evidence_text(&s[0]),
            "Same mobile number in all three · same photo in two"
        );
    }
    #[test]
    fn similar_name_alone_is_not_enough() {
        let mut g = Graph::default();
        g.insert_record(rec("a", acct("icloud"), "Rosa Medina"));
        g.insert_record(rec("b", Source::Network(Network::Bluesky), "Rosa Medina"));
        assert!(find_merge_suggestions(&g, "1", &Default::default()).is_empty());
    }
    #[test]
    fn similar_name_with_mutuals_links() {
        let mut g = Graph::default();
        let mut a = rec("a", acct("icloud"), "Rosa Medina");
        a.mutuals = 5;
        let mut b = rec("b", Source::Network(Network::Bluesky), "Rosa Medina");
        b.mutuals = 3;
        g.insert_record(a);
        g.insert_record(b);
        let s = find_merge_suggestions(&g, "1", &Default::default());
        assert_eq!(s.len(), 1);
        assert!(s[0].evidence.contains(&DupEvidence::SharedMutuals(3)));
        assert_eq!(evidence_text(&s[0]), "Similar name · 3 people in common");
    }
    #[test]
    fn same_photo_and_similar_name_links_but_photo_alone_does_not() {
        let mut g = Graph::default();
        let mut a = rec("a", acct("icloud"), "Rosa Medina");
        a.photo_hash = Some(1);
        let mut b = rec("b", Source::Network(Network::X), "Rosa Medina");
        b.photo_hash = Some(1);
        let mut c = rec("c", Source::Network(Network::X), "Zed Quill");
        c.photo_hash = Some(1);
        g.insert_record(a);
        g.insert_record(b);
        g.insert_record(c);
        let s = find_merge_suggestions(&g, "1", &Default::default());
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].nodes.len(), 2);
    }
    #[test]
    fn default_avatar_is_not_the_same_photo() {
        let mut g = Graph::default();
        let mut a = rec("a", acct("icloud"), "Rosa Medina");
        a.photo_hash = Some(1);
        a.default_avatar = true;
        let mut b = rec("b", Source::Network(Network::X), "Rosa Medina");
        b.photo_hash = Some(1);
        b.default_avatar = true;
        g.insert_record(a);
        g.insert_record(b);
        assert!(find_merge_suggestions(&g, "1", &Default::default()).is_empty());
    }
    #[test]
    fn dismissed_pair_is_not_resuggested() {
        let g = two_same_phone();
        let s = find_merge_suggestions(&g, "1", &Default::default());
        let dismissed = [s[0].nodes.clone()].into_iter().collect();
        assert!(find_merge_suggestions(&g, "1", &dismissed).is_empty());
    }
    #[test]
    fn groups_never_suggested() {
        let mut g = Graph::default();
        for (id, net) in [("a", Network::Discord), ("b", Network::Telegram)] {
            let mut r = rec(id, Source::Network(net), "Book Club");
            r.is_group = true;
            r.phones = vec!["555-013-7781".into()];
            r.mutuals = 10;
            g.insert_record(r);
        }
        assert!(find_merge_suggestions(&g, "1", &Default::default()).is_empty());
    }
    #[test]
    fn same_email_links() {
        let mut g = Graph::default();
        let mut a = rec("a", acct("icloud"), "Rosa");
        a.emails = vec!["Rosa@Example.com".into()];
        let mut b = rec("b", acct("google"), "Someone Else");
        b.emails = vec![" rosa@example.com".into()];
        g.insert_record(a);
        g.insert_record(b);
        let s = find_merge_suggestions(&g, "1", &Default::default());
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].evidence, vec![DupEvidence::SameEmail]);
        assert_eq!(evidence_text(&s[0]), "Same email on both accounts");
    }
    #[test]
    fn nameless_nodes_are_not_similar() {
        let mut g = Graph::default();
        for (id, name) in [("a", ""), ("b", "   "), ("c", "")] {
            let mut r = rec(id, acct("icloud"), name);
            r.mutuals = 5;
            r.photo_hash = Some(4);
            g.insert_record(r);
        }
        assert!(find_merge_suggestions(&g, "1", &Default::default()).is_empty());
    }
    #[test]
    fn evidence_text_examples() {
        assert_eq!(
            evidence_text(&sug(
                2,
                vec![DupEvidence::SamePhone, DupEvidence::SamePhoto],
                2,
                2
            )),
            "Same phone number on both accounts · same photo"
        );
        assert_eq!(
            evidence_text(&sug(
                3,
                vec![DupEvidence::SamePhone, DupEvidence::SamePhoto],
                3,
                2
            )),
            "Same mobile number in all three · same photo in two"
        );
        assert_eq!(
            evidence_text(&sug(4, vec![DupEvidence::SamePhone], 4, 0)),
            "Same mobile number in all 4"
        );
        assert_eq!(
            evidence_text(&sug(
                4,
                vec![DupEvidence::SamePhone, DupEvidence::SamePhoto],
                3,
                3
            )),
            "Same mobile number in 3 of 4 · same photo in 3"
        );
    }
    /// `n` records in a chain: record i shares one number with i-1 and one with i+1.
    fn chain(n: usize) -> Graph {
        let mut g = Graph::default();
        for i in 0..n {
            let mut r = rec(&format!("c{i:04}"), acct("icloud"), &format!("Person {i}"));
            r.phones = vec![format!("+1555{i:07}"), format!("+1555{:07}", i + 1)];
            g.insert_record(r);
        }
        g
    }
    #[test]
    fn long_chains_fall_back_to_disjoint_pairs() {
        let s = find_merge_suggestions(&chain(10), "1", &Default::default());
        assert!(!s.is_empty());
        let mut seen = BTreeSet::new();
        for m in &s {
            assert!(
                m.nodes.len() >= 2 && m.nodes.len() <= MAX_MERGE_GROUP,
                "{m:?}"
            );
            for n in &m.nodes {
                assert!(seen.insert(n.clone()), "{n:?} in two suggestions");
            }
            assert!(m.evidence.contains(&DupEvidence::SamePhone));
        }
        assert_eq!(s.len(), 5);
        assert_eq!(
            s,
            find_merge_suggestions(&chain(10), "1", &Default::default())
        );
    }
    #[test]
    fn groups_up_to_the_cap_stay_whole() {
        let s = find_merge_suggestions(&chain(MAX_MERGE_GROUP), "1", &Default::default());
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].nodes.len(), MAX_MERGE_GROUP);
    }
    #[test]
    fn strongest_pair_wins_in_a_long_chain() {
        // c0..c5 chained by phone; c2 and c3 also share an email.
        let mut g = Graph::default();
        for i in 0..6 {
            let mut r = rec(&format!("c{i}"), acct("icloud"), &format!("Person {i}"));
            r.phones = vec![format!("+1555{i:07}"), format!("+1555{:07}", i + 1)];
            if i == 2 || i == 3 {
                r.emails = vec!["shared@example.com".into()];
            }
            g.insert_record(r);
        }
        let s = find_merge_suggestions(&g, "1", &Default::default());
        let n = |id: &str| g.node_of(&RecordId(id.into())).unwrap().clone();
        assert!(s
            .iter()
            .any(|m| m.nodes == vec![n("c2"), n("c3")]
                && m.evidence.contains(&DupEvidence::SameEmail)));
        assert!(s.iter().all(|m| m.nodes.len() == 2));
    }
    #[test]
    fn excluded_nodes_take_no_part() {
        let g = rosa_three();
        let a = g.node_of(&RecordId("a".into())).unwrap().clone();
        let s = find_merge_suggestions_excluding(
            &g,
            "1",
            &Default::default(),
            &[a.clone()].into_iter().collect(),
        );
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].nodes.len(), 2);
        assert!(!s[0].nodes.contains(&a));
    }
    #[test]
    fn suggestions_sorted_and_deterministic() {
        let mut g = two_same_phone();
        let mut c = rec("c", acct("icloud"), "Zed");
        c.phones = vec!["555-222-3333".into()];
        let mut d = rec("d", acct("google"), "Zed Q");
        d.phones = vec!["5552223333".into()];
        g.insert_record(c);
        g.insert_record(d);
        let s = find_merge_suggestions(&g, "1", &Default::default());
        assert_eq!(s.len(), 2);
        assert!(s[0].nodes < s[1].nodes);
        assert_eq!(s, find_merge_suggestions(&g, "1", &Default::default()));
    }
}

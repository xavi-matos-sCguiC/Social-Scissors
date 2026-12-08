//! The 10-card batch composer: value cards by weight, calibration cards, pair guard.

use crate::config::*;
use crate::deck::cards::{card_ref, Card, CardKind, CardRef};
use crate::model::{NodeId, RecordId};
use crate::time::Timestamp;
use rand::distributions::WeightedIndex;
use rand::prelude::Distribution;
use rand::seq::SliceRandom;
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// All candidate cards. Task 13 builds this from the graph, signals, suggestions and verifications.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CardPool {
    pub cards: Vec<Card>,
    /// Node to records for every node appearing in any card (used by the pair guard).
    pub held_records: BTreeMap<NodeId, Vec<RecordId>>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CalibrationHistory {
    pub last_used: BTreeMap<NodeId, Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Batch {
    pub cards: Vec<Card>,
}

fn kind_of(c: &Card) -> CardKind {
    match c {
        Card::Node { kind, .. } => kind.clone(),
        Card::Merge(_) => CardKind::Merge,
        Card::Verification { .. } => CardKind::Verification,
    }
}

fn weight_of(k: &CardKind) -> u32 {
    match k {
        CardKind::Verification => WEIGHT_VERIFICATION,
        CardKind::Bot => WEIGHT_BOT,
        CardKind::Merge => WEIGHT_MERGE,
        CardKind::Unclear => WEIGHT_UNCLEAR,
        CardKind::Stale => WEIGHT_STALE,
        // Fresh cards only enter weighted draws as last-resort fillers.
        CardKind::Fresh => WEIGHT_STALE,
    }
}

fn records_of_node<'a>(pool: &'a CardPool, n: &NodeId) -> &'a [RecordId] {
    pool.held_records.get(n).map_or(&[], Vec::as_slice)
}

fn merge_records(pool: &CardPool, c: &Card) -> BTreeSet<RecordId> {
    match c {
        Card::Merge(m) => m
            .nodes
            .iter()
            .flat_map(|n| records_of_node(pool, n).iter().cloned())
            .collect(),
        _ => BTreeSet::new(),
    }
}

/// Draw one card by kind weight (kinds with no cards carry no weight), then uniformly within the kind.
fn draw_weighted(rest: &mut Vec<Card>, rng: &mut ChaCha8Rng) -> Option<Card> {
    let mut kinds: Vec<CardKind> = Vec::new();
    for c in rest.iter() {
        let k = kind_of(c);
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    if kinds.is_empty() {
        return None;
    }
    let dist = WeightedIndex::new(kinds.iter().map(weight_of)).ok()?;
    let kind = &kinds[dist.sample(rng)];
    let idxs: Vec<usize> = (0..rest.len())
        .filter(|&i| kind_of(&rest[i]) == *kind)
        .collect();
    let i = *idxs.choose(rng)?;
    Some(rest.remove(i))
}

pub fn compose_batch(
    pool: &CardPool,
    history: &mut CalibrationHistory,
    rng: &mut ChaCha8Rng,
    now: Timestamp,
) -> Batch {
    // Step 1: pair guard.
    let mut merges: Vec<(CardRef, &Card)> = pool
        .cards
        .iter()
        .filter(|c| matches!(c, Card::Merge(_)))
        .map(|c| (card_ref(c), c))
        .collect();
    merges.sort_by(|a, b| a.0.cmp(&b.0));
    let held: BTreeSet<RecordId> = merges
        .iter()
        .flat_map(|(_, c)| merge_records(pool, c))
        .collect();
    // A person with an open verification card shows only on that card.
    let verifying: BTreeSet<RecordId> = pool
        .cards
        .iter()
        .filter_map(|c| match c {
            Card::Verification { records, .. } => Some(records.iter().cloned()),
            _ => None,
        })
        .flatten()
        .collect();
    let mut used: BTreeSet<RecordId> = BTreeSet::new();
    let mut kept_merges: BTreeSet<CardRef> = BTreeSet::new();
    for (r, c) in &merges {
        let recs = merge_records(pool, c);
        if recs.is_disjoint(&used) {
            used.extend(recs);
            kept_merges.insert(r.clone());
        }
    }
    let mut seen: BTreeSet<CardRef> = BTreeSet::new();
    let mut remaining: Vec<Card> = Vec::new();
    for c in &pool.cards {
        let r = card_ref(c);
        let ok = match c {
            Card::Node { node, .. } => !records_of_node(pool, node)
                .iter()
                .any(|x| held.contains(x) || verifying.contains(x)),
            Card::Merge(_) => kept_merges.contains(&r),
            Card::Verification { records, .. } => !records.iter().any(|x| held.contains(x)),
        };
        if ok && seen.insert(r) {
            remaining.push(c.clone());
        }
    }

    // Cards on calibration cooldown are not eligible at all.
    let cooling = |c: &Card| match c {
        Card::Node {
            node,
            kind: CardKind::Fresh,
        } => history
            .last_used
            .get(node)
            .is_some_and(|t| Timestamp::days_between(*t, now) < CALIBRATION_COOLDOWN_DAYS),
        _ => false,
    };
    remaining.retain(|c| !cooling(c));

    let is_value = |c: &Card| !matches!(kind_of(c), CardKind::Fresh);
    let mut picked: Vec<Card> = Vec::new();

    // Step 2: value slots.
    let mut value: Vec<Card> = remaining.iter().filter(|c| is_value(c)).cloned().collect();
    for _ in 0..VALUE_SLOTS {
        match draw_weighted(&mut value, rng) {
            Some(c) => picked.push(c),
            None => break,
        }
    }
    let picked_refs: BTreeSet<CardRef> = picked.iter().map(card_ref).collect();
    remaining.retain(|c| !picked_refs.contains(&card_ref(c)));

    // Step 3: calibration slots.
    let mut fresh: Vec<Card> = remaining
        .iter()
        .filter(|c| kind_of(c) == CardKind::Fresh)
        .cloned()
        .collect();
    fresh.shuffle(rng);
    let mut stale: Vec<Card> = remaining
        .iter()
        .filter(|c| kind_of(c) == CardKind::Stale)
        .cloned()
        .collect();
    stale.shuffle(rng);
    let mut calib: Vec<Card> = Vec::new();
    let n_fresh = MIN_FRESH_IN_CALIBRATION.min(fresh.len());
    calib.extend(fresh.drain(..n_fresh));
    while calib.len() < CALIBRATION_SLOTS && !stale.is_empty() {
        calib.push(stale.remove(0));
    }
    while calib.len() < CALIBRATION_SLOTS && !fresh.is_empty() {
        calib.push(fresh.remove(0));
    }
    picked.extend(calib);
    let picked_refs: BTreeSet<CardRef> = picked.iter().map(card_ref).collect();
    remaining.retain(|c| !picked_refs.contains(&card_ref(c)));

    // Step 4: top up from anything left (weights apply again).
    while picked.len() < BATCH_SIZE {
        match draw_weighted(&mut remaining, rng) {
            Some(c) => picked.push(c),
            None => break,
        }
    }

    for c in &picked {
        if let Card::Node {
            node,
            kind: CardKind::Fresh,
        } = c
        {
            history.last_used.insert(node.clone(), now);
        }
    }
    picked.shuffle(rng);
    Batch { cards: picked }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deck::cards::VerificationKind;
    use crate::signals::duplicates::MergeSuggestion;
    use rand::SeedableRng;

    fn rng(s: u64) -> ChaCha8Rng {
        ChaCha8Rng::seed_from_u64(s)
    }
    fn now() -> Timestamp {
        Timestamp(1_800_000_000)
    }
    fn nid(s: &str) -> NodeId {
        NodeId(s.into())
    }
    fn node_card(p: &mut CardPool, name: &str, kind: CardKind) {
        let id = nid(name);
        p.held_records
            .insert(id.clone(), vec![RecordId(format!("contacts:{name}"))]);
        p.cards.push(Card::Node { node: id, kind });
    }
    fn merge_card(p: &mut CardPool, a: &str, b: &str) {
        let mut nodes = vec![nid(a), nid(b)];
        nodes.sort();
        p.cards.push(Card::Merge(MergeSuggestion {
            nodes,
            evidence: vec![],
            phone_nodes: 0,
            email_nodes: 0,
            photo_nodes: 0,
        }));
    }
    fn verification(p: &mut CardPool, i: usize) {
        p.cards.push(Card::Verification {
            kind: VerificationKind::Reappeared,
            records: vec![RecordId(format!("v:{i}"))],
            at: now(),
        });
    }
    /// Counts in order: verification, bot, merge, unclear, stale, fresh.
    fn pool_with(v: usize, b: usize, m: usize, u: usize, s: usize, f: usize) -> CardPool {
        let mut p = CardPool::default();
        for i in 0..v {
            verification(&mut p, i);
        }
        for i in 0..b {
            node_card(&mut p, &format!("bot{i}"), CardKind::Bot);
        }
        for i in 0..m {
            let (a, c) = (format!("ma{i}"), format!("mb{i}"));
            for n in [&a, &c] {
                p.held_records
                    .insert(nid(n), vec![RecordId(format!("contacts:{n}"))]);
            }
            merge_card(&mut p, &a, &c);
        }
        for i in 0..u {
            node_card(&mut p, &format!("unc{i}"), CardKind::Unclear);
        }
        for i in 0..s {
            node_card(&mut p, &format!("stale{i}"), CardKind::Stale);
        }
        for i in 0..f {
            node_card(&mut p, &format!("fresh{i}"), CardKind::Fresh);
        }
        p
    }
    fn rich_pool() -> CardPool {
        pool_with(4, 4, 4, 4, 4, 4)
    }
    fn pool_with_fresh(n: usize) -> CardPool {
        pool_with(0, 0, 0, 0, 0, n)
    }
    /// Two merges overlap on contacts:shared; the shared node and a verification also hold it.
    /// Eligible cards stay under BATCH_SIZE so every survivor is always drawn.
    fn pool_overlapping_merges() -> CardPool {
        let mut p = pool_with(0, 0, 0, 1, 1, 1);
        node_card(&mut p, "shared", CardKind::Fresh);
        let shared = RecordId("contacts:shared".into());
        for n in ["left", "right", "x1", "x2"] {
            let mut recs = vec![RecordId(format!("contacts:{n}"))];
            if n == "left" || n == "right" {
                recs.push(shared.clone());
            }
            p.held_records.insert(nid(n), recs);
        }
        merge_card(&mut p, "left", "x1");
        merge_card(&mut p, "right", "x2");
        p
    }
    fn count_kind(b: &Batch, k: CardKind) -> usize {
        b.cards.iter().filter(|c| kind_of(c) == k).count()
    }
    fn unique_refs(b: &Batch) -> usize {
        b.cards.iter().map(card_ref).collect::<BTreeSet<_>>().len()
    }
    fn contains_node_card_for(p: &CardPool, b: &Batch, rec: &str) -> bool {
        b.cards.iter().any(|c| match c {
            Card::Node { node, .. } => p
                .held_records
                .get(node)
                .is_some_and(|rs| rs.contains(&RecordId(rec.into()))),
            _ => false,
        })
    }

    #[test]
    fn full_pool_has_ten_with_at_least_two_fresh() {
        let b = compose_batch(&rich_pool(), &mut Default::default(), &mut rng(1), now());
        assert_eq!(b.cards.len(), 10);
        assert!(count_kind(&b, CardKind::Fresh) >= 2);
    }
    #[test]
    fn verifications_dominate_when_plentiful() {
        let mut v = 0;
        for s in 0..200 {
            v += count_kind(
                &compose_batch(
                    &pool_with(20, 20, 20, 20, 20, 20),
                    &mut Default::default(),
                    &mut rng(s),
                    now(),
                ),
                CardKind::Verification,
            );
        }
        assert!(
            v as f64 / 200.0 > 1.5,
            "about 2 verifications per batch expected, got {}",
            v as f64 / 200.0
        );
    }
    #[test]
    fn fresh_not_reused_within_cooldown() {
        let mut h = CalibrationHistory::default();
        let p = pool_with_fresh(2);
        compose_batch(&p, &mut h, &mut rng(1), now());
        let b = compose_batch(&p, &mut h, &mut rng(2), now().plus_secs(86_400));
        assert_eq!(count_kind(&b, CardKind::Fresh), 0);
    }
    #[test]
    fn small_pool_yields_short_batch_without_repeats() {
        let b = compose_batch(
            &pool_with(0, 0, 0, 1, 1, 1),
            &mut Default::default(),
            &mut rng(3),
            now(),
        );
        assert_eq!(b.cards.len(), 3);
        assert_eq!(unique_refs(&b), 3);
    }
    #[test]
    fn empty_pool_yields_empty_batch() {
        assert!(compose_batch(
            &CardPool::default(),
            &mut Default::default(),
            &mut rng(4),
            now()
        )
        .cards
        .is_empty());
    }
    #[test]
    fn record_in_two_suggestions_held_until_both_resolved() {
        let p = pool_overlapping_merges();
        for seed in 0..50 {
            let b = compose_batch(&p, &mut Default::default(), &mut rng(seed), now());
            assert_eq!(count_kind(&b, CardKind::Merge), 1, "seed {seed}");
            assert!(
                !contains_node_card_for(&p, &b, "contacts:shared"),
                "seed {seed}"
            );
        }
    }
    #[test]
    fn held_merge_surfaces_after_first_resolved() {
        let mut p = pool_overlapping_merges();
        let kept = p
            .cards
            .iter()
            .filter(|c| matches!(c, Card::Merge(_)))
            .min_by_key(|c| card_ref(c))
            .map(card_ref)
            .unwrap();
        p.cards.retain(|c| card_ref(c) != kept);
        for seed in 0..50 {
            let b = compose_batch(&p, &mut Default::default(), &mut rng(seed), now());
            assert_eq!(count_kind(&b, CardKind::Merge), 1, "seed {seed}");
            assert!(b.cards.iter().all(|c| card_ref(c) != kept));
        }
    }
    #[test]
    fn verification_on_held_record_is_held() {
        let mut p = pool_overlapping_merges();
        p.cards.push(Card::Verification {
            kind: VerificationKind::Reappeared,
            records: vec![RecordId("contacts:shared".into())],
            at: now(),
        });
        verification(&mut p, 99); // unrelated one must still appear
        for seed in 0..50 {
            let b = compose_batch(&p, &mut Default::default(), &mut rng(seed), now());
            assert_eq!(count_kind(&b, CardKind::Verification), 1, "seed {seed}");
        }
    }
    #[test]
    fn same_seed_same_batch() {
        let p = rich_pool();
        assert_eq!(
            compose_batch(&p, &mut Default::default(), &mut rng(9), now()).cards,
            compose_batch(&p, &mut Default::default(), &mut rng(9), now()).cards
        );
    }
}

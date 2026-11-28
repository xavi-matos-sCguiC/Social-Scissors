//! Freshness signals: who is a likely cut (stale) and who the user clearly knows (fresh).

use crate::config::{
    DORMANT_DAYS, FREQUENCY_REASK_DAYS, FRESH_INTERACTION_DAYS, FRESH_MIN_MUTUALS,
    FRESH_MIN_NETWORKS, STALE_MAX_MUTUALS, STALE_NO_INTERACTION_DAYS,
};
use crate::graph::Graph;
use crate::model::{FrequencyAnswer, NodeId, Source};
use crate::time::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FreshReason {
    RecentInteraction(Timestamp),
    ManyNetworks(usize),
    ManyMutuals(u32),
    Answered(FrequencyAnswer),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Freshness {
    Fresh(FreshReason),
    Stale,
    Unclear,
}

/// An answer counts only while it is not older than `FREQUENCY_REASK_DAYS`.
fn live_answer(g: &Graph, n: &NodeId, now: Timestamp) -> Option<FrequencyAnswer> {
    let a = g.node(n)?.answer.as_ref()?;
    (Timestamp::days_between(a.at, now) <= FREQUENCY_REASK_DAYS).then_some(a.frequency)
}

pub fn freshness(g: &Graph, n: &NodeId, now: Timestamp) -> Freshness {
    // Rule 1: a live answer always wins over inference.
    match live_answer(g, n, now) {
        Some(f @ (FrequencyAnswer::ThisWeek | FrequencyAnswer::ThisMonth)) => {
            return Freshness::Fresh(FreshReason::Answered(f));
        }
        Some(FrequencyAnswer::Rarely | FrequencyAnswer::Never) => return Freshness::Stale,
        _ => {}
    }

    let records = g.records_of(n);
    let latest = records.iter().filter_map(|r| r.last_interaction).max();
    let max_mutuals = records.iter().map(|r| r.mutuals).max().unwrap_or(0);

    // Rule 2: recent interaction (a contact borrows it from network records via the max).
    if let Some(t) = latest {
        if Timestamp::days_between(t, now) <= FRESH_INTERACTION_DAYS {
            return Freshness::Fresh(FreshReason::RecentInteraction(t));
        }
    }

    // Rule 3: many networks or many mutuals.
    let presences: BTreeSet<&str> = records
        .iter()
        .map(|r| match &r.source {
            Source::Contacts(_) => "Contacts",
            Source::Network(net) => net.display(),
        })
        .collect();
    if presences.len() >= FRESH_MIN_NETWORKS {
        return Freshness::Fresh(FreshReason::ManyNetworks(presences.len()));
    }
    if max_mutuals >= FRESH_MIN_MUTUALS {
        return Freshness::Fresh(FreshReason::ManyMutuals(max_mutuals));
    }

    // Rule 4: interaction data exists but is old, and few mutuals.
    if let Some(t) = latest {
        if Timestamp::days_between(t, now) > STALE_NO_INTERACTION_DAYS
            && max_mutuals <= STALE_MAX_MUTUALS
        {
            return Freshness::Stale;
        }
    }

    // Rule 5: dormant account with few mutuals.
    let last_post = records.iter().filter_map(|r| r.last_post).max();
    if let Some(p) = last_post {
        if Timestamp::days_between(p, now) > DORMANT_DAYS && max_mutuals <= STALE_MAX_MUTUALS {
            return Freshness::Stale;
        }
    }

    Freshness::Unclear
}

/// True when there is no interaction data on any record and the answer is missing or expired.
pub fn needs_answer(g: &Graph, n: &NodeId, now: Timestamp) -> bool {
    if g.node(n).is_none() {
        return false;
    }
    let has_interaction = g.records_of(n).iter().any(|r| r.last_interaction.is_some());
    !has_interaction && live_answer(g, n, now).is_none()
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// (month 1..=12, day 1..=31) in UTC from Unix seconds (Hinnant's civil_from_days).
fn month_day_utc(t: Timestamp) -> (usize, i64) {
    let z = t.0.div_euclid(86_400) + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (month as usize, day)
}

pub fn familiar_reason_text(r: &FreshReason) -> String {
    match r {
        FreshReason::RecentInteraction(t) => {
            let (m, d) = month_day_utc(*t);
            format!("You contacted them on {} {}", MONTHS[m - 1], d)
        }
        FreshReason::ManyNetworks(n) => format!("They're on {n} of your networks"),
        FreshReason::ManyMutuals(n) => format!("You have {n} people in common"),
        FreshReason::Answered(FrequencyAnswer::ThisWeek) => {
            "You said you contact them this week".to_string()
        }
        FreshReason::Answered(_) => "You said you contact them this month".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountRef, Network, Record, RecordId};

    #[allow(non_snake_case)]
    fn T(s: i64) -> Timestamp {
        Timestamp(s)
    }
    fn now() -> Timestamp {
        T(1_800_000_000)
    }
    fn days_ago(d: i64) -> Timestamp {
        T(now().0 - d * 86_400)
    }
    fn n() -> NodeId {
        NodeId("n0000000000".to_string())
    }

    fn blank(source: Source, id: &str) -> Record {
        Record {
            id: RecordId(id.to_string()),
            source,
            native_id: id.to_string(),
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
            mutuals: 0,
            last_interaction: None,
            last_post: None,
            connected_since: None,
            edited_at: None,
            version: 1,
        }
    }
    fn contact(id: &str) -> Record {
        let acct = AccountRef {
            id: "a".into(),
            display: "Phone".into(),
            read_only: false,
            also_in: String::new(),
        };
        blank(Source::Contacts(acct), id)
    }
    fn net(network: Network, id: &str) -> Record {
        blank(Source::Network(network), id)
    }

    fn g_contact_only() -> Graph {
        let mut g = Graph::default();
        g.insert_record(contact("c1"));
        g
    }
    fn g_interaction(at: Timestamp, mutuals: u32) -> Graph {
        let mut g = Graph::default();
        let mut r = net(Network::Telegram, "t1");
        r.last_interaction = Some(at);
        r.mutuals = mutuals;
        g.insert_record(r);
        g
    }
    fn g_contact_merged_with_telegram(at: Timestamp) -> Graph {
        let mut g = Graph::default();
        let a = g.insert_record(contact("c1"));
        let mut r = net(Network::Telegram, "t1");
        r.last_interaction = Some(at);
        let b = g.insert_record(r);
        g.merge(&[a, b]);
        g
    }
    /// The graph has no public answer setter, so patch the node through serde.
    fn with_answer(g: Graph, f: FrequencyAnswer, at: i64) -> Graph {
        let mut v = serde_json::to_value(&g).unwrap();
        v["nodes"][&n().0]["answer"] =
            serde_json::json!({"frequency": f, "channels": [], "at": at});
        serde_json::from_value(v).unwrap()
    }
    fn g_answer(f: FrequencyAnswer, at: i64) -> Graph {
        with_answer(g_contact_only(), f, at)
    }
    fn g_answer_and_interaction(f: FrequencyAnswer, at: Timestamp) -> Graph {
        with_answer(g_interaction(at, 0), f, now().0)
    }

    #[test]
    fn answer_this_week_is_fresh_even_without_data() {
        assert!(matches!(
            freshness(&g_answer(FrequencyAnswer::ThisWeek, 10), &n(), T(20)),
            Freshness::Fresh(FreshReason::Answered(_))
        ));
    }
    #[test]
    fn answer_never_beats_recent_interaction() {
        assert_eq!(
            freshness(
                &g_answer_and_interaction(FrequencyAnswer::Never, days_ago(5)),
                &n(),
                now()
            ),
            Freshness::Stale
        );
    }
    #[test]
    fn contact_borrows_telegram_interaction_through_merge() {
        assert!(matches!(
            freshness(&g_contact_merged_with_telegram(days_ago(10)), &n(), now()),
            Freshness::Fresh(FreshReason::RecentInteraction(_))
        ));
    }
    #[test]
    fn no_data_is_unclear_and_needs_answer() {
        let g = g_contact_only();
        assert_eq!(freshness(&g, &n(), now()), Freshness::Unclear);
        assert!(needs_answer(&g, &n(), now()));
    }
    #[test]
    fn old_answer_is_reasked() {
        assert!(needs_answer(
            &g_answer(FrequencyAnswer::ThisMonth, days_ago(366).0),
            &n(),
            now()
        ));
    }
    #[test]
    fn three_hundred_sixty_six_days_silent_few_mutuals_is_stale() {
        assert_eq!(
            freshness(&g_interaction(days_ago(366), 2), &n(), now()),
            Freshness::Stale
        );
    }

    #[test]
    fn expired_answer_is_ignored_by_rule_one() {
        let g = with_answer(
            g_interaction(days_ago(5), 0),
            FrequencyAnswer::Never,
            days_ago(366).0,
        );
        assert!(matches!(
            freshness(&g, &n(), now()),
            Freshness::Fresh(FreshReason::RecentInteraction(_))
        ));
    }
    #[test]
    fn contact_plus_two_networks_is_many_networks() {
        let mut g = Graph::default();
        let a = g.insert_record(contact("c1"));
        let b = g.insert_record(net(Network::Telegram, "t1"));
        let c = g.insert_record(net(Network::Bluesky, "b1"));
        g.merge(&[a, b, c]);
        assert_eq!(
            freshness(&g, &n(), now()),
            Freshness::Fresh(FreshReason::ManyNetworks(3))
        );
    }
    #[test]
    fn many_mutuals_is_fresh() {
        assert_eq!(
            freshness(&g_interaction(days_ago(200), 10), &n(), now()),
            Freshness::Fresh(FreshReason::ManyMutuals(10))
        );
    }
    #[test]
    fn dormant_account_few_mutuals_is_stale() {
        let mut g = Graph::default();
        let mut r = net(Network::Mastodon, "m1");
        r.last_post = Some(days_ago(400));
        g.insert_record(r);
        assert_eq!(freshness(&g, &n(), now()), Freshness::Stale);
    }
    #[test]
    fn moderately_old_interaction_is_unclear() {
        assert_eq!(
            freshness(&g_interaction(days_ago(200), 2), &n(), now()),
            Freshness::Unclear
        );
    }

    #[test]
    fn text_recent_interaction() {
        // 2026-11-21 12:00:00 UTC
        let t = T(1_795_262_400);
        assert_eq!(
            familiar_reason_text(&FreshReason::RecentInteraction(t)),
            "You contacted them on Nov 21"
        );
        // 2024-02-29 (leap day) and a single-digit day: 2025-01-05
        assert_eq!(
            familiar_reason_text(&FreshReason::RecentInteraction(T(1_709_164_800))),
            "You contacted them on Feb 29"
        );
        assert_eq!(
            familiar_reason_text(&FreshReason::RecentInteraction(T(1_736_035_200))),
            "You contacted them on Jan 5"
        );
    }
    #[test]
    fn text_many_networks() {
        assert_eq!(
            familiar_reason_text(&FreshReason::ManyNetworks(3)),
            "They're on 3 of your networks"
        );
    }
    #[test]
    fn text_many_mutuals() {
        assert_eq!(
            familiar_reason_text(&FreshReason::ManyMutuals(12)),
            "You have 12 people in common"
        );
    }
    #[test]
    fn text_answered() {
        assert_eq!(
            familiar_reason_text(&FreshReason::Answered(FrequencyAnswer::ThisWeek)),
            "You said you contact them this week"
        );
        assert_eq!(
            familiar_reason_text(&FreshReason::Answered(FrequencyAnswer::ThisMonth)),
            "You said you contact them this month"
        );
    }
}

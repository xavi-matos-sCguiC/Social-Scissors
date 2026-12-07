//! Bot and impersonator signals, with plain-language reasons for the card.

use crate::config::{BOT_FOLLOW_RATIO, BOT_MIN_SIGNALS, BOT_NEW_ACCOUNT_DAYS, NAME_SIMILARITY};
use crate::graph::Graph;
use crate::model::{Record, RecordId, Source};
use crate::time::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BotSignal {
    NewAccount { days: i64 },
    FollowRatio { following: u32, followers: u32 },
    DefaultAvatar,
    NoMutuals,
    Impersonates { of: RecordId },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BotAssessment {
    pub signals: Vec<BotSignal>,
    pub suspected: bool,
    /// Age of the assessed account in whole days, when known. Used for the impersonation text.
    pub age_days: Option<i64>,
}

fn empty() -> BotAssessment {
    BotAssessment {
        signals: vec![],
        suspected: false,
        age_days: None,
    }
}

fn name_of(r: &Record) -> Option<String> {
    r.display_name
        .as_deref()
        .or(r.handle.as_deref())
        .map(str::to_lowercase)
}

fn impersonated(g: &Graph, r: &Record) -> Option<RecordId> {
    // A platform's default silhouette is shared by everyone who never set a photo.
    if r.default_avatar {
        return None;
    }
    let photo = r.photo_hash?;
    let created = r.account_created?;
    let name = name_of(r)?;
    let my_node = g.node_of(&r.id)?;
    g.all_records()
        .filter(|o| o.id != r.id && !o.is_group)
        .filter(|o| matches!(o.source, Source::Network(_)))
        .filter(|o| g.node_of(&o.id) != Some(my_node))
        .filter(|o| !o.default_avatar && o.photo_hash == Some(photo))
        .filter(|o| o.account_created.is_some_and(|t| t < created))
        .find(|o| name_of(o).is_some_and(|n| strsim::jaro_winkler(&name, &n) >= NAME_SIMILARITY))
        .map(|o| o.id.clone())
}

pub fn assess_bot(g: &Graph, r: &RecordId, now: Timestamp) -> BotAssessment {
    let Some(rec) = g.record(r) else {
        return empty();
    };
    if rec.is_group || matches!(rec.source, Source::Contacts(_)) {
        return empty();
    }
    let age_days = rec
        .account_created
        .map(|t| Timestamp::days_between(t, now).max(0));
    let mut signals = vec![];
    if let Some(days) = age_days {
        if days < BOT_NEW_ACCOUNT_DAYS {
            signals.push(BotSignal::NewAccount { days });
        }
    }
    if let Some(following) = rec.following {
        let followers = rec.followers.unwrap_or(0);
        if f64::from(following) / f64::from(followers.max(1)) >= BOT_FOLLOW_RATIO {
            signals.push(BotSignal::FollowRatio {
                following,
                followers,
            });
        }
    }
    if rec.default_avatar {
        signals.push(BotSignal::DefaultAvatar);
    }
    if rec.mutuals == 0 {
        signals.push(BotSignal::NoMutuals);
    }
    let impersonates = impersonated(g, rec);
    let suspected = impersonates.is_some() || signals.len() >= BOT_MIN_SIGNALS;
    if let Some(of) = impersonates {
        signals.push(BotSignal::Impersonates { of });
    }
    BotAssessment {
        signals,
        suspected,
        age_days,
    }
}

fn plural(n: i64, unit: &str) -> String {
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn age_phrase(days: i64) -> String {
    if days < 14 {
        plural(days, "day")
    } else if days / 7 < 9 {
        plural(days / 7, "week")
    } else {
        plural(days / 30, "month")
    }
}

fn thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn bot_reason_text(a: &BotAssessment, g: &Graph) -> String {
    let mut parts: Vec<String> = vec![];
    let mut original: Option<String> = None;
    for s in &a.signals {
        if let BotSignal::Impersonates { of } = s {
            original = Some(match g.record(of) {
                Some(o) => match (&o.handle, &o.display_name) {
                    (Some(h), _) => format!("@{}", h.trim_start_matches('@')),
                    (None, Some(n)) => n.clone(),
                    (None, None) => of.0.clone(),
                },
                None => of.0.clone(),
            });
        }
    }
    let impersonating = original.is_some();
    for s in &a.signals {
        match s {
            // The impersonation sentence already states the age.
            BotSignal::NewAccount { .. } if impersonating => {}
            BotSignal::NewAccount { days } => {
                parts.push(format!("account {} old", age_phrase(*days)))
            }
            BotSignal::FollowRatio {
                following,
                followers,
            } => {
                parts.push(format!("{} follows", thousands(*following)));
                parts.push(format!(
                    "{} {}",
                    thousands(*followers),
                    if *followers == 1 {
                        "follower"
                    } else {
                        "followers"
                    }
                ));
            }
            BotSignal::DefaultAvatar => parts.push("default avatar".to_string()),
            BotSignal::NoMutuals => parts.push("no mutuals".to_string()),
            BotSignal::Impersonates { .. } => {}
        }
    }
    let mut sentences: Vec<String> = vec![];
    if let Some(o) = original {
        let age = a
            .age_days
            .map(|d| format!(" This account is {} old.", age_phrase(d)))
            .unwrap_or_default();
        sentences.push(format!(
            "Possible impersonator: same name and photo as {o}, who you already follow.{age}"
        ));
    }
    if !parts.is_empty() {
        sentences.push(format!("Bot signals: {}.", parts.join(", ")));
    }
    sentences.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountRef, Network};

    fn now() -> Timestamp {
        Timestamp(1_800_000_000)
    }
    fn age_days(d: i64) -> Timestamp {
        Timestamp(now().0 - d * 86_400)
    }
    fn rid(s: &str) -> RecordId {
        RecordId(s.to_string())
    }
    fn blank(id: &str, source: Source) -> Record {
        Record {
            id: rid(id),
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
    fn g_bot(age: Timestamp, following: u32, followers: u32, avatar: bool, mutuals: u32) -> Graph {
        let mut g = Graph::default();
        let mut r = blank("x:1", Source::Network(Network::X));
        r.account_created = Some(age);
        r.following = Some(following);
        r.followers = Some(followers);
        r.default_avatar = avatar;
        r.mutuals = mutuals;
        g.insert_record(r);
        g
    }
    fn g_impersonator() -> Graph {
        let mut g = Graph::default();
        let mut real = blank("ig:real", Source::Network(Network::Instagram));
        real.handle = Some("ana.lucia".into());
        real.display_name = Some("Ana Lucia".into());
        real.photo_hash = Some(42);
        real.account_created = Some(age_days(2000));
        real.mutuals = 30;
        real.following = Some(100);
        real.followers = Some(300);
        let mut fake = blank("ig:fake", Source::Network(Network::Instagram));
        fake.handle = Some("ana.lucia.official".into());
        fake.display_name = Some("Ana Lucia".into());
        fake.photo_hash = Some(42);
        fake.account_created = Some(age_days(65));
        fake.mutuals = 5;
        fake.following = Some(100);
        fake.followers = Some(300);
        g.insert_record(real);
        g.insert_record(fake);
        g
    }
    fn g_contact_only() -> Graph {
        let mut g = Graph::default();
        let acct = AccountRef {
            id: "a".into(),
            display: "Gmail".into(),
            read_only: true,
            also_in: String::new(),
        };
        g.insert_record(blank("contacts:1", Source::Contacts(acct)));
        g
    }

    #[test]
    fn three_signals_is_suspected() {
        let a = assess_bot(&g_bot(age_days(21), 4800, 2, true, 0), &rid("x:1"), now());
        assert!(a.suspected);
        assert_eq!(a.signals.len(), 4);
    }
    #[test]
    fn two_signals_is_not_suspected() {
        assert!(!assess_bot(&g_bot(age_days(21), 10, 50, true, 4), &rid("x:1"), now()).suspected);
    }
    #[test]
    fn impersonation_alone_is_suspected() {
        let a = assess_bot(&g_impersonator(), &rid("ig:fake"), now());
        assert!(a.suspected);
        assert!(a
            .signals
            .iter()
            .any(|s| matches!(s, BotSignal::Impersonates { .. })));
    }
    #[test]
    fn older_original_is_not_flagged_as_impersonating_newer_copy() {
        assert!(!assess_bot(&g_impersonator(), &rid("ig:real"), now()).suspected);
    }
    #[test]
    fn contacts_never_assessed() {
        assert!(assess_bot(&g_contact_only(), &rid("contacts:1"), now())
            .signals
            .is_empty());
    }
    #[test]
    fn reason_text_lists_signals() {
        let g = g_bot(age_days(21), 4800, 2, true, 0);
        let t = bot_reason_text(&assess_bot(&g, &rid("x:1"), now()), &g);
        assert_eq!(
            t,
            "Bot signals: account 3 weeks old, 4,800 follows, 2 followers, default avatar, no mutuals."
        );
    }
    #[test]
    fn impersonation_text() {
        let g = g_impersonator();
        let t = bot_reason_text(&assess_bot(&g, &rid("ig:fake"), now()), &g);
        assert_eq!(
            t,
            "Possible impersonator: same name and photo as @ana.lucia, who you already follow. This account is 2 months old."
        );
    }
    #[test]
    fn shared_default_silhouette_is_not_impersonation() {
        let mut g = Graph::default();
        for (id, days) in [("x:old", 3000), ("x:new", 400)] {
            let mut r = blank(id, Source::Network(Network::X));
            r.display_name = Some("John Smith".into());
            r.photo_hash = Some(0xdead);
            r.default_avatar = true;
            r.account_created = Some(age_days(days));
            r.mutuals = 4;
            g.insert_record(r);
        }
        for id in ["x:old", "x:new"] {
            let a = assess_bot(&g, &rid(id), now());
            assert!(
                !a.signals
                    .iter()
                    .any(|s| matches!(s, BotSignal::Impersonates { .. })),
                "{id} flagged as impersonator"
            );
            assert!(!a.suspected, "{id} suspected");
        }
    }
    #[test]
    fn age_and_plural_boundaries() {
        assert_eq!(age_phrase(13), "13 days");
        assert_eq!(age_phrase(14), "2 weeks");
        assert_eq!(age_phrase(62), "8 weeks");
        assert_eq!(age_phrase(63), "2 months");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_234_567), "1,234,567");
        let g = g_bot(age_days(1), 40, 1, false, 3);
        let t = bot_reason_text(&assess_bot(&g, &rid("x:1"), now()), &g);
        assert_eq!(t, "Bot signals: account 1 day old, 40 follows, 1 follower.");
    }
}

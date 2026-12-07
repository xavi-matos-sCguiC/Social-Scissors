//! Confirm dialogs for swipes that look like mistakes, and break suggestions after repeats.

use crate::config::BREAK_AFTER_MISTAKES;
use crate::decisions::types::Action;
use crate::deck::cards::{card_title, classify_node, Card, CardKind};
use crate::graph::Graph;
use crate::signals::bots::{assess_bot, bot_reason_text};
use crate::signals::freshness::{familiar_reason_text, freshness, Freshness};
use crate::time::Timestamp;

#[derive(Debug, Clone, PartialEq)]
pub enum Guard {
    CutFamiliar { title: String, reason: String },
    KeepBot { title: String, reason: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum BreakKind {
    Calm,
    Playful,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GuardCopy {
    pub title: String,
    pub body: String,
    pub confirm: String,
    pub mistake: String,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GuardSession {
    mistakes: u8,
}

/// The guard (if any) for this swipe. For node cards the kind is re-derived
/// from the graph at decide time, never taken from the card the caller holds:
/// an answer or a merge since the card was drawn can make a node familiar or a bot.
pub fn guard_for(card: &Card, action: &Action, g: &Graph, now: Timestamp) -> Option<Guard> {
    let Card::Node { node, .. } = card else {
        return None;
    };
    let kind = classify_node(g, node, now);
    match (&kind, action) {
        (
            CardKind::Fresh,
            Action::Cut {
                confirmed: false, ..
            },
        ) => {
            let Freshness::Fresh(reason) = freshness(g, node, now) else {
                return None;
            };
            Some(Guard::CutFamiliar {
                title: card_title(card, g),
                reason: familiar_reason_text(&reason),
            })
        }
        (CardKind::Bot, Action::Keep { confirmed: false }) => {
            let rec = g.node(node)?.records.iter().find_map(|r| {
                let a = assess_bot(g, r, now);
                a.suspected.then_some(a)
            })?;
            Some(Guard::KeepBot {
                title: card_title(card, g),
                reason: bot_reason_text(&rec, g),
            })
        }
        _ => None,
    }
}

impl GuardSession {
    /// Counts a "my mistake" tap. The second one in a session suggests a break and restarts the count.
    pub fn record_mistake(&mut self, g: &Guard) -> Option<BreakKind> {
        self.mistakes = self.mistakes.saturating_add(1);
        if u32::from(self.mistakes) < BREAK_AFTER_MISTAKES {
            return None;
        }
        self.mistakes = 0;
        Some(match g {
            Guard::KeepBot { .. } => BreakKind::Playful,
            Guard::CutFamiliar { .. } => BreakKind::Calm,
        })
    }
    pub fn reset(&mut self) {
        self.mistakes = 0;
    }
}

pub fn guard_copy(g: &Guard) -> GuardCopy {
    match g {
        Guard::CutFamiliar { title, reason } => {
            let first = title.split_whitespace().next().unwrap_or(title);
            GuardCopy {
                title: format!("Cut {title}?"),
                body: format!("{reason}. People you're in touch with usually stay."),
                confirm: format!("Yes, cut {first}"),
                mistake: "My mistake, don't cut".to_string(),
            }
        }
        Guard::KeepBot { title, reason } => GuardCopy {
            title: format!("Keep {title}?"),
            body: format!("{reason} Keeping it leaves a likely fake account connected to you."),
            confirm: "Yes, keep it".to_string(),
            mistake: "My mistake, don't keep".to_string(),
        },
    }
}

pub fn break_copy(k: BreakKind) -> (String, String) {
    match k {
        BreakKind::Calm => (
            "Time for a short break?".to_string(),
            "That's the second time a swipe almost cut someone you're in touch with. Pruning goes better with fresh eyes, and your progress is saved.".to_string(),
        ),
        BreakKind::Playful => (
            "Your thumb is on autopilot".to_string(),
            "A bot nearly got waved through just now, and that's the second near-miss. Swiping this fast, even the fake accounts start looking friendly. Shake it out and come back sharp; your progress is saved.".to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Network, Record, RecordId, Source};

    fn now() -> Timestamp {
        Timestamp(1_800_000_000)
    }
    fn blank(id: &str) -> Record {
        Record {
            id: RecordId(id.to_string()),
            source: Source::Network(Network::X),
            native_id: id.to_string(),
            handle: None,
            display_name: Some("Ana Lucia Rivera".into()),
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
    /// One fresh person (recent interaction) and one bot-looking account.
    fn g() -> Graph {
        let mut g = Graph::default();
        let mut f = blank("x:fresh");
        f.last_interaction = Some(Timestamp(now().0 - 86_400));
        g.insert_record(f);
        let mut b = blank("x:bot");
        b.account_created = Some(Timestamp(now().0 - 10 * 86_400));
        b.following = Some(5000);
        b.followers = Some(10);
        b.default_avatar = true;
        g.insert_record(b);
        g
    }
    fn card(id: &str, kind: CardKind) -> Card {
        let g = g();
        Card::Node {
            node: g.node_of(&RecordId(id.to_string())).unwrap().clone(),
            kind,
        }
    }
    fn fresh_card() -> Card {
        card("x:fresh", CardKind::Fresh)
    }
    fn bot_card() -> Card {
        card("x:bot", CardKind::Bot)
    }
    fn cut(confirmed: bool) -> Action {
        Action::Cut {
            confirmed,
            report: false,
            already_removed_on: None,
        }
    }
    fn cut_familiar() -> Guard {
        Guard::CutFamiliar {
            title: "Ana".into(),
            reason: "r".into(),
        }
    }
    fn keep_bot() -> Guard {
        Guard::KeepBot {
            title: "Ana".into(),
            reason: "r".into(),
        }
    }

    #[test]
    fn cutting_fresh_is_guarded() {
        assert!(matches!(
            guard_for(&fresh_card(), &cut(false), &g(), now()),
            Some(Guard::CutFamiliar { .. })
        ));
    }
    #[test]
    fn confirmed_cut_is_not_guarded() {
        assert!(guard_for(&fresh_card(), &cut(true), &g(), now()).is_none());
    }
    #[test]
    fn keeping_bot_is_guarded() {
        assert!(matches!(
            guard_for(&bot_card(), &Action::Keep { confirmed: false }, &g(), now()),
            Some(Guard::KeepBot { .. })
        ));
    }
    #[test]
    fn other_combinations_are_not_guarded() {
        assert!(guard_for(
            &fresh_card(),
            &Action::Keep { confirmed: false },
            &g(),
            now()
        )
        .is_none());
        assert!(guard_for(&bot_card(), &cut(false), &g(), now()).is_none());
        assert!(guard_for(&bot_card(), &Action::Keep { confirmed: true }, &g(), now()).is_none());
    }
    #[test]
    fn guard_ignores_the_kind_the_caller_passes() {
        // A familiar node passed as Stale or Bot is still guarded on Cut.
        for k in [CardKind::Stale, CardKind::Bot, CardKind::Unclear] {
            assert!(
                matches!(
                    guard_for(&card("x:fresh", k.clone()), &cut(false), &g(), now()),
                    Some(Guard::CutFamiliar { .. })
                ),
                "{k:?}"
            );
        }
        // A bot passed as Stale or Fresh is still guarded on Keep.
        for k in [CardKind::Stale, CardKind::Fresh] {
            assert!(
                matches!(
                    guard_for(
                        &card("x:bot", k.clone()),
                        &Action::Keep { confirmed: false },
                        &g(),
                        now()
                    ),
                    Some(Guard::KeepBot { .. })
                ),
                "{k:?}"
            );
        }
    }
    #[test]
    fn guard_carries_title_and_reason() {
        match guard_for(&fresh_card(), &cut(false), &g(), now()) {
            Some(Guard::CutFamiliar { title, reason }) => {
                assert_eq!(title, card_title(&fresh_card(), &g()));
                assert!(!reason.is_empty());
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    #[test]
    fn second_mistake_breaks_with_kind_of_trigger() {
        let mut s = GuardSession::default();
        assert_eq!(s.record_mistake(&cut_familiar()), None);
        assert_eq!(s.record_mistake(&keep_bot()), Some(BreakKind::Playful));
    }
    #[test]
    fn cut_familiar_second_mistake_is_calm_and_count_restarts() {
        let mut s = GuardSession::default();
        s.record_mistake(&keep_bot());
        assert_eq!(s.record_mistake(&cut_familiar()), Some(BreakKind::Calm));
        assert_eq!(s.record_mistake(&cut_familiar()), None);
    }
    #[test]
    fn reset_clears_count() {
        let mut s = GuardSession::default();
        s.record_mistake(&cut_familiar());
        s.reset();
        assert_eq!(s.record_mistake(&cut_familiar()), None);
    }
    #[test]
    fn copy_is_exact() {
        let c = guard_copy(&Guard::CutFamiliar {
            title: "Ana Lucia".into(),
            reason: "You talked last week".into(),
        });
        assert_eq!(c.title, "Cut Ana Lucia?");
        assert_eq!(
            c.body,
            "You talked last week. People you're in touch with usually stay."
        );
        assert_eq!(c.confirm, "Yes, cut Ana");
        assert_eq!(c.mistake, "My mistake, don't cut");
        let c = guard_copy(&Guard::KeepBot {
            title: "@bot".into(),
            reason: "Made 10 days ago.".into(),
        });
        assert_eq!(c.title, "Keep @bot?");
        assert_eq!(
            c.body,
            "Made 10 days ago. Keeping it leaves a likely fake account connected to you."
        );
        assert_eq!(c.confirm, "Yes, keep it");
        assert_eq!(c.mistake, "My mistake, don't keep");
        assert_eq!(break_copy(BreakKind::Calm).0, "Time for a short break?");
        assert_eq!(
            break_copy(BreakKind::Playful).0,
            "Your thumb is on autopilot"
        );
        assert!(break_copy(BreakKind::Playful)
            .1
            .ends_with("your progress is saved."));
    }
}

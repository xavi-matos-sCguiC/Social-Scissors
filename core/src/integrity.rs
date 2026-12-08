//! Source reconciliation: absorb what a re-read of a whole source changed and
//! turn every disappearance into a verified cut or a verification card.

use std::collections::{BTreeMap, HashMap};

use crate::config::MASS_DISAPPEARANCE_MIN;
use crate::decisions::types::{Action, MergeResolution};
use crate::deck::cards::{Card, VerificationKind};
use crate::model::{Record, RecordId, Source};
use crate::time::Timestamp;

#[derive(Debug, Clone, PartialEq)]
pub struct Reconciliation {
    pub added: Vec<Record>,
    /// (old, new)
    pub updated: Vec<(Record, Record)>,
    pub verified_cuts: Vec<RecordId>,
    pub cards: Vec<Card>,
    pub os_joined: Vec<Vec<RecordId>>,
}

/// How much of a source a re-read saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadScope {
    /// Every record the source holds: anything missing has disappeared.
    Full,
    /// Only some records (e.g. limited contacts access): nothing missing is
    /// reported, but new and edited records are taken in.
    Limited,
    /// The app knows the whole account is gone (removed from the device):
    /// like `Full`, without the suspect-drop guard, so its records become
    /// verified cuts or one mass-disappearance card (§6.7).
    AccountRemoved,
}

/// What a source re-read changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceSummary {
    pub added: usize,
    pub updated: usize,
    pub verified_cuts: usize,
    /// Verification cards that were not already waiting.
    pub new_cards: usize,
    /// A `Full` read lost too much of the source to be trusted (see
    /// `config::SUSPECT_DROP_FRACTION`): it was taken in as `Limited`, so
    /// nothing was reported gone and no cut was verified.
    pub suspect_drop: bool,
}

/// True when the record belongs to `source`. Contacts accounts compare by
/// their stable id, so a renamed account is still the same source.
pub fn in_source(r: &Record, source: &Source) -> bool {
    match (&r.source, source) {
        (Source::Contacts(a), Source::Contacts(b)) => a.id == b.id,
        (a, b) => a == b,
    }
}

fn contact_fields_differ(a: &Record, b: &Record) -> bool {
    a.display_name != b.display_name
        || a.phones != b.phones
        || a.emails != b.emails
        || a.photo_hash != b.photo_hash
}

/// Aggregate id of an Android native id of the form `agg:{id}/...`.
fn aggregate_of(native_id: &str) -> Option<&str> {
    native_id
        .strip_prefix("agg:")?
        .split_once('/')
        .map(|(a, _)| a)
}

/// Compare a full re-read (`fresh`) with what the app knew. Nothing is removed
/// here (R9): disappearances stay in the graph until the user decides.
pub fn reconcile(
    source: &Source,
    known: &[&Record],
    fresh: &[Record],
    decided: &dyn Fn(&RecordId) -> Option<(Action, Timestamp)>,
    pending_cut: &dyn Fn(&RecordId) -> bool,
    now: Timestamp,
) -> Reconciliation {
    let known_by_id: HashMap<&RecordId, &Record> = known.iter().map(|r| (&r.id, *r)).collect();
    let fresh_ids: std::collections::HashSet<&RecordId> = fresh.iter().map(|r| &r.id).collect();

    let mut added = Vec::new();
    let mut updated = Vec::new();
    let mut reappeared = Vec::new();
    let mut conflicting = Vec::new();

    for f in fresh {
        match known_by_id.get(&f.id) {
            None => {
                if matches!(decided(&f.id), Some((Action::Cut { .. }, _))) && !pending_cut(&f.id) {
                    reappeared.push(f.id.clone());
                }
                added.push(f.clone());
            }
            Some(old) if old.version != f.version => {
                let combined = matches!(
                    decided(&f.id),
                    Some((Action::SamePerson(MergeResolution::Combine { .. }), _))
                );
                if combined && contact_fields_differ(old, f) {
                    conflicting.push(f.id.clone());
                } else {
                    updated.push(((*old).clone(), f.clone()));
                }
            }
            Some(_) => {}
        }
    }

    let mut verified_cuts = Vec::new();
    let mut disappeared: Vec<(RecordId, Option<Timestamp>)> = Vec::new();
    for k in known {
        if fresh_ids.contains(&k.id) {
            continue;
        }
        let latest = decided(&k.id);
        if matches!(latest, Some((Action::Cut { .. }, _))) || pending_cut(&k.id) {
            verified_cuts.push(k.id.clone());
        } else {
            let keep_at = match latest {
                Some((Action::Keep { .. }, at)) => Some(at),
                _ => None,
            };
            disappeared.push((k.id.clone(), keep_at));
        }
    }

    verified_cuts.sort();
    disappeared.sort();
    reappeared.sort();
    conflicting.sort();

    let mut cards = Vec::new();
    if disappeared.len() >= MASS_DISAPPEARANCE_MIN {
        cards.push(Card::Verification {
            kind: VerificationKind::MassDisappearance {
                source: source.clone(),
                count: disappeared.len(),
            },
            records: disappeared.into_iter().map(|(r, _)| r).collect(),
            at: now,
        });
    } else {
        for (id, keep_at) in disappeared {
            cards.push(Card::Verification {
                kind: VerificationKind::Disappeared {
                    decided_keep_at: keep_at,
                },
                records: vec![id],
                at: now,
            });
        }
    }
    for (kind, ids) in [
        (VerificationKind::Reappeared, reappeared),
        (VerificationKind::ConflictingEdit, conflicting),
    ] {
        for id in ids {
            cards.push(Card::Verification {
                kind: kind.clone(),
                records: vec![id],
                at: now,
            });
        }
    }

    let mut groups: BTreeMap<&str, Vec<RecordId>> = BTreeMap::new();
    for f in fresh {
        if let Some(agg) = aggregate_of(&f.native_id) {
            groups.entry(agg).or_default().push(f.id.clone());
        }
    }
    let os_joined = groups
        .into_values()
        .filter(|g| g.len() >= 2)
        .map(|mut g| {
            g.sort();
            g
        })
        .collect();

    Reconciliation {
        added,
        updated,
        verified_cuts,
        cards,
        os_joined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AccountRef;

    fn now() -> Timestamp {
        Timestamp(1000)
    }
    fn src() -> Source {
        Source::Contacts(AccountRef {
            id: "acct".into(),
            display: "Acct".into(),
            read_only: false,
            also_in: String::new(),
        })
    }
    fn rid(s: &str) -> RecordId {
        RecordId(s.into())
    }
    fn mk(id: &str, version: u64) -> Record {
        Record {
            id: rid(id),
            source: src(),
            native_id: format!("n-{id}"),
            handle: None,
            display_name: Some(format!("Name {id}")),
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
            version,
        }
    }
    fn parse(specs: &[&str]) -> Vec<Record> {
        specs
            .iter()
            .map(|s| {
                let (id, v) = s.split_once('@').unwrap();
                mk(id, v.parse().unwrap())
            })
            .collect()
    }
    fn known(specs: &[&str]) -> Vec<&'static Record> {
        let leaked: &'static [Record] = Box::leak(parse(specs).into_boxed_slice());
        leaked.iter().collect()
    }
    fn known_n(n: usize) -> Vec<&'static Record> {
        let ids: Vec<String> = (0..n).map(|i| format!("r{i:02}@1")).collect();
        let refs: Vec<&str> = ids.iter().map(|s| s.as_str()).collect();
        known(&refs)
    }
    fn fresh(specs: &[&str]) -> Vec<Record> {
        parse(specs)
    }
    fn none(_: &RecordId) -> Option<(Action, Timestamp)> {
        None
    }
    fn no_pending(_: &RecordId) -> bool {
        false
    }
    fn kept_at(ts: Timestamp) -> impl Fn(&RecordId) -> Option<(Action, Timestamp)> {
        move |_| Some((Action::Keep { confirmed: true }, ts))
    }
    fn pending_for(id: &'static str) -> impl Fn(&RecordId) -> bool {
        move |r| r.0 == id
    }
    fn cut_done(id: &'static str) -> impl Fn(&RecordId) -> Option<(Action, Timestamp)> {
        move |r| {
            (r.0 == id).then_some((
                Action::Cut {
                    confirmed: true,
                    report: false,
                    already_removed_on: None,
                },
                Timestamp(10),
            ))
        }
    }

    #[test]
    fn new_and_edited_records_are_absorbed() {
        let r = reconcile(
            &src(),
            &known(&["a@1", "b@1"]),
            &fresh(&["a@2", "b@1", "c@1"]),
            &none,
            &no_pending,
            now(),
        );
        assert_eq!(r.added.len(), 1);
        assert_eq!(r.updated.len(), 1);
        assert!(r.cards.is_empty());
    }
    #[test]
    fn undecided_disappearance_is_carded() {
        let r = reconcile(
            &src(),
            &known(&["a@1", "b@1"]),
            &fresh(&["a@1"]),
            &none,
            &no_pending,
            now(),
        );
        assert!(matches!(
            r.cards[0],
            Card::Verification {
                kind: VerificationKind::Disappeared {
                    decided_keep_at: None
                },
                ..
            }
        ));
    }
    #[test]
    fn kept_then_gone_mentions_keep() {
        let r = reconcile(
            &src(),
            &known(&["a@1"]),
            &fresh(&[]),
            &kept_at(Timestamp(50)),
            &no_pending,
            now(),
        );
        assert!(matches!(
            r.cards[0],
            Card::Verification {
                kind: VerificationKind::Disappeared {
                    decided_keep_at: Some(Timestamp(50))
                },
                ..
            }
        ));
    }
    #[test]
    fn disappearance_of_pending_cut_is_verified_not_carded() {
        let r = reconcile(
            &src(),
            &known(&["a@1"]),
            &fresh(&[]),
            &none,
            &pending_for("a"),
            now(),
        );
        assert_eq!(r.verified_cuts, vec![rid("a")]);
        assert!(r.cards.is_empty());
    }
    #[test]
    fn mass_disappearance_at_threshold_groups() {
        let r = reconcile(&src(), &known_n(20), &fresh(&[]), &none, &no_pending, now());
        assert_eq!(r.cards.len(), 1);
        assert!(matches!(
            r.cards[0],
            Card::Verification {
                kind: VerificationKind::MassDisappearance { count: 20, .. },
                ..
            }
        ));
    }
    #[test]
    fn nineteen_missing_are_individual() {
        assert_eq!(
            reconcile(&src(), &known_n(19), &fresh(&[]), &none, &no_pending, now())
                .cards
                .len(),
            19
        );
    }
    #[test]
    fn cut_record_reappearing_is_carded() {
        let r = reconcile(
            &src(),
            &known(&[]),
            &fresh(&["a@1"]),
            &cut_done("a"),
            &no_pending,
            now(),
        );
        assert!(matches!(
            r.cards[0],
            Card::Verification {
                kind: VerificationKind::Reappeared,
                ..
            }
        ));
    }
    #[test]
    fn edit_to_combined_record_is_conflicting_not_updated() {
        let combine = |r: &RecordId| {
            (r.0 == "a").then(|| {
                (
                    Action::SamePerson(MergeResolution::Combine {
                        chosen: vec![rid("a")],
                        keep_in: AccountRef {
                            id: "acct".into(),
                            display: "Acct".into(),
                            read_only: false,
                            also_in: String::new(),
                        },
                    }),
                    Timestamp(5),
                )
            })
        };
        let mut f = fresh(&["a@2"]);
        f[0].phones = vec!["+1555".into()];
        let r = reconcile(&src(), &known(&["a@1"]), &f, &combine, &no_pending, now());
        assert!(r.updated.is_empty());
        assert_eq!(r.cards.len(), 1);
        assert!(matches!(
            r.cards[0],
            Card::Verification {
                kind: VerificationKind::ConflictingEdit,
                ..
            }
        ));
    }
    #[test]
    fn android_aggregate_records_are_os_joined() {
        let mut f = fresh(&["b@1", "a@1", "c@1"]);
        f[0].native_id = "agg:7/2".into();
        f[1].native_id = "agg:7/1".into();
        f[2].native_id = "agg:9/1".into();
        let r = reconcile(&src(), &known(&[]), &f, &none, &no_pending, now());
        assert_eq!(r.os_joined, vec![vec![rid("a"), rid("b")]]);
    }
}

//! Expands a decision into the concrete tasks it needs.
//!
//! `KeepOneVersion`, `KeepBoth` and `Separate` (conflicting-edit verification
//! actions) have no graph or task effect in plan 1; conflict handling comes
//! with plan 4.
//! `LetGo`, `Later` and `Check` also produce none.

use super::types::{LinkOutAction, Task, TaskId, TaskKind, TaskMode, TaskState};
use crate::decisions::{Action, Decision, DecisionId, MergeResolution};
use crate::deck::cards::Card;
use crate::graph::Graph;
use crate::links::profile_link;
use crate::model::{Network, NodeId, Record, RecordId, Source};
use crate::signals::bots::assess_bot;
use crate::time::Timestamp;
use sha2::{Digest, Sha256};

/// First 16 bytes of sha256(decision id bytes ‖ index as u64 LE), as 32 hex characters.
pub fn task_id(d: &DecisionId, index: usize) -> TaskId {
    let mut h = Sha256::new();
    h.update(d.0.as_bytes());
    h.update((index as u64).to_le_bytes());
    let digest = h.finalize();
    TaskId(digest[..16].iter().map(|b| format!("{b:02x}")).collect())
}

fn is_contact(g: &Graph, r: &RecordId) -> bool {
    matches!(g.record(r).map(|r| &r.source), Some(Source::Contacts(_)))
}

/// Records the card covers: contacts first, then the rest, each in record order.
fn card_records(card: &Card, g: &Graph) -> Vec<RecordId> {
    let ids: Vec<RecordId> = match card {
        Card::Node { node, .. } => g.node(node).map(|n| n.records.clone()).unwrap_or_default(),
        Card::Merge(m) => m
            .nodes
            .iter()
            .flat_map(|n| g.node(n).map(|n| n.records.clone()).unwrap_or_default())
            .collect(),
        Card::Verification { records, .. } => records.clone(),
    };
    let (mut contacts, others): (Vec<_>, Vec<_>) = ids.into_iter().partition(|r| is_contact(g, r));
    contacts.extend(others);
    contacts
}

fn card_nodes(card: &Card, g: &Graph) -> Vec<NodeId> {
    match card {
        Card::Node { node, .. } => vec![node.clone()],
        Card::Merge(m) => m.nodes.clone(),
        Card::Verification { records, .. } => {
            let mut out: Vec<NodeId> = vec![];
            for r in records {
                if let Some(n) = g.node_of(r) {
                    if !out.contains(n) {
                        out.push(n.clone());
                    }
                }
            }
            out
        }
    }
}

fn removal_action(net: Network, rec: &Record) -> Option<LinkOutAction> {
    Some(match net {
        Network::WhatsApp | Network::Telegram => return None,
        Network::Facebook => LinkOutAction::Unfriend,
        Network::Instagram
        | Network::X
        | Network::Bluesky
        | Network::Mastodon
        | Network::TikTok => LinkOutAction::Unfollow,
        Network::LinkedIn => LinkOutAction::RemoveConnection,
        Network::Snapchat => LinkOutAction::RemoveFriend,
        Network::Discord if rec.is_group => LinkOutAction::LeaveServer,
        Network::Discord => LinkOutAction::RemoveFriend,
        Network::Reddit if rec.is_group => LinkOutAction::LeaveCommunity,
        Network::Reddit => LinkOutAction::RemoveFriend,
    })
}

struct Out<'a> {
    d: &'a Decision,
    tasks: Vec<Task>,
}

impl Out<'_> {
    fn push(&mut self, kind: TaskKind, mode: TaskMode) {
        let id = task_id(&self.d.id, self.tasks.len());
        self.tasks.push(Task {
            id,
            decision: self.d.id.clone(),
            kind,
            mode,
            state: TaskState::Pending,
        });
    }
}

fn cut(
    out: &mut Out,
    g: &Graph,
    records: &[RecordId],
    report: bool,
    already_removed_on: Option<Network>,
    bot: bool,
) {
    // The contacts this cut deletes are backed up first, in one task, so a
    // Restore or Undo can bring them back (§4, "backups").
    let deleted: Vec<RecordId> = records
        .iter()
        .filter(|r| {
            matches!(g.record(r).map(|r| &r.source),
                Some(Source::Contacts(a)) if !a.read_only)
        })
        .cloned()
        .collect();
    if !deleted.is_empty() {
        out.push(TaskKind::Backup { records: deleted }, TaskMode::Background);
    }
    for rid in records {
        let Some(rec) = g.record(rid) else { continue };
        match &rec.source {
            Source::Contacts(acct) if acct.read_only => out.push(
                TaskKind::ManualContactRemoval {
                    record: rid.clone(),
                    account: acct.clone(),
                },
                TaskMode::NeedsUser,
            ),
            Source::Contacts(_) => out.push(
                TaskKind::DeleteContact {
                    record: rid.clone(),
                    combine_copy: false,
                    version: rec.version,
                },
                TaskMode::Background,
            ),
            Source::Network(Network::WhatsApp) => {}
            Source::Network(net) => {
                let net = *net;
                // These networks take the report through their API (§7), so the
                // link-out must not ask the user to report a second time.
                let api_report = report
                    && matches!(
                        net,
                        Network::Telegram | Network::Bluesky | Network::Mastodon
                    );
                let mut action = None;
                if net == Network::Telegram {
                    out.push(
                        TaskKind::DeleteTelegramContact {
                            record: rid.clone(),
                        },
                        TaskMode::Background,
                    );
                } else if already_removed_on == Some(net) {
                    out.push(
                        TaskKind::VerifyRemoval {
                            record: rid.clone(),
                            network: net,
                        },
                        TaskMode::Background,
                    );
                } else if let Some(mut a) = removal_action(net, rec) {
                    if bot && !rec.is_group && !api_report {
                        a = LinkOutAction::BlockOrReport;
                    }
                    action = Some(a);
                    out.push(
                        TaskKind::LinkOut {
                            record: rid.clone(),
                            network: net,
                            action: a,
                            link: profile_link(rec),
                        },
                        TaskMode::NeedsUser,
                    );
                }
                if report {
                    if api_report {
                        out.push(
                            TaskKind::ApiReport {
                                record: rid.clone(),
                                network: net,
                            },
                            TaskMode::Background,
                        );
                    } else if action != Some(LinkOutAction::BlockOrReport) {
                        out.push(
                            TaskKind::LinkOut {
                                record: rid.clone(),
                                network: net,
                                action: LinkOutAction::Report,
                                link: profile_link(rec),
                            },
                            TaskMode::NeedsUser,
                        );
                    }
                }
            }
        }
    }
}

fn combine(
    out: &mut Out,
    g: &Graph,
    all: &[RecordId],
    chosen: &[RecordId],
    keep_in: &crate::model::AccountRef,
) {
    // Every contact the combine reads or deletes is backed up first;
    // network records have nothing to back up.
    let backed_up: Vec<RecordId> = chosen
        .iter()
        .filter(|r| is_contact(g, r))
        .cloned()
        .collect();
    if !backed_up.is_empty() {
        out.push(
            TaskKind::Backup { records: backed_up },
            TaskMode::Background,
        );
    }
    out.push(
        TaskKind::CombineContacts {
            into: keep_in.clone(),
            records: chosen.to_vec(),
            versions: chosen
                .iter()
                .filter_map(|r| g.record(r).map(|rec| (r.clone(), rec.version)))
                .collect(),
        },
        TaskMode::Background,
    );
    let kept = chosen
        .iter()
        .find(|r| {
            matches!(g.record(r).map(|r| &r.source),
                Some(Source::Contacts(a)) if a.id == keep_in.id)
        })
        .cloned();
    for r in chosen {
        let is_network = matches!(g.record(r).map(|r| &r.source), Some(Source::Network(_)));
        if Some(r) != kept.as_ref() && !is_network {
            out.push(
                TaskKind::DeleteContact {
                    record: r.clone(),
                    combine_copy: true,
                    version: g.record(r).map_or(0, |rec| rec.version),
                },
                TaskMode::Background,
            );
        }
    }
    let leftover: Vec<RecordId> = all
        .iter()
        .filter(|r| !chosen.contains(r))
        .cloned()
        .collect();
    if !leftover.is_empty() {
        let mut records = leftover.clone();
        records.extend(kept);
        out.push(
            TaskKind::SoftLink { records, leftover },
            TaskMode::Background,
        );
    }
}

pub fn tasks_for(d: &Decision, card: &Card, g: &Graph, now: Timestamp) -> Vec<Task> {
    let mut out = Out { d, tasks: vec![] };
    let records = card_records(card, g);
    match &d.action {
        Action::Keep { .. } => {
            for node in card_nodes(card, g) {
                out.push(TaskKind::MarkKept { node }, TaskMode::Background);
            }
        }
        Action::Cut {
            report,
            already_removed_on,
            ..
        } => {
            let bot = card_nodes(card, g)
                .iter()
                .filter_map(|n| g.node(n))
                .flat_map(|n| n.records.iter())
                .any(|r| assess_bot(g, r, now).suspected);
            cut(&mut out, g, &records, *report, *already_removed_on, bot);
        }
        Action::SamePerson(MergeResolution::PlatformLink) => {
            out.push(TaskKind::PlatformLink { records }, TaskMode::Background)
        }
        Action::SamePerson(MergeResolution::SoftLink) => out.push(
            TaskKind::SoftLink {
                records,
                leftover: vec![],
            },
            TaskMode::Background,
        ),
        Action::SamePerson(MergeResolution::Combine { chosen, keep_in }) => {
            combine(&mut out, g, &records, chosen, keep_in)
        }
        Action::DifferentPeople => {
            let nodes = card_nodes(card, g);
            out.push(TaskKind::MarkSeparate { nodes }, TaskMode::Background)
        }
        Action::Restore => {
            for record in records {
                out.push(TaskKind::RestoreContact { record }, TaskMode::Background);
            }
        }
        Action::Answer(_) => {
            if let Card::Node { node, .. } = card {
                out.push(
                    TaskKind::SaveAnswer { node: node.clone() },
                    TaskMode::Background,
                );
            }
        }
        Action::Later
        | Action::Check
        | Action::LetGo
        | Action::ReviewIndividually
        | Action::KeepOneVersion(_)
        | Action::KeepBoth
        | Action::Separate => {}
    }
    out.tasks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decisions::Decision;
    use crate::deck::cards::{card_ref, tests::blank, CardKind};
    use crate::model::{AccountRef, DeviceId};
    use crate::signals::duplicates::MergeSuggestion;

    fn now() -> Timestamp {
        Timestamp(1_800_000_000)
    }
    fn acct(id: &str, display: &str, ro: bool) -> AccountRef {
        AccountRef {
            id: id.into(),
            display: display.into(),
            read_only: ro,
            also_in: String::new(),
        }
    }
    fn contact(id: &str, a: AccountRef) -> Record {
        blank(Source::Contacts(a), id)
    }
    fn net(id: &str, n: Network) -> Record {
        blank(Source::Network(n), id)
    }
    /// All records merged into one node.
    fn one_node(recs: Vec<Record>) -> Graph {
        let mut g = Graph::default();
        let nodes: Vec<NodeId> = recs.into_iter().map(|r| g.insert_record(r)).collect();
        g.merge(&nodes).unwrap();
        g
    }
    fn node_card(_name: &str) -> Card {
        Card::Node {
            node: NodeId("n0000000000".into()),
            kind: CardKind::Stale,
        }
    }
    fn dec(card: &Card, action: Action) -> Decision {
        Decision {
            id: DecisionId("d1".into()),
            card: card_ref(card),
            action,
            at: now(),
            device: DeviceId("dev".into()),
            undoes: None,
        }
    }
    fn cut_action() -> Action {
        Action::Cut {
            confirmed: true,
            report: false,
            already_removed_on: None,
        }
    }
    fn cut_dec() -> Decision {
        dec(&node_card(""), cut_action())
    }
    fn g_dana() -> Graph {
        one_node(vec![
            net("fb", Network::Facebook),
            contact("c1", acct("a", "iCloud", false)),
            net("li", Network::LinkedIn),
            net("ig", Network::Instagram),
        ])
    }
    fn bot_rec(id: &str, n: Network) -> Record {
        let mut r = net(id, n);
        r.account_created = Some(Timestamp(now().0 - 86_400 * 5));
        r.default_avatar = true;
        r.mutuals = 0;
        r
    }
    fn g_bot() -> Graph {
        one_node(vec![bot_rec("x1", Network::X)])
    }
    fn g_masto_bot() -> Graph {
        one_node(vec![bot_rec("m1", Network::Mastodon)])
    }
    fn g_read_only() -> Graph {
        one_node(vec![contact("ro1", acct("ro", "Work", true))])
    }
    fn g_rosa() -> Graph {
        one_node(vec![
            contact("r1", acct("icloud", "iCloud", false)),
            contact("r2", acct("google", "Google (personal)", false)),
            contact("r3", acct("exch", "Exchange (work)", false)),
        ])
    }
    fn merge_card_rosa() -> Card {
        let g = g_rosa();
        let n = g.node_of(&RecordId("r1".into())).unwrap().clone();
        Card::Merge(MergeSuggestion {
            nodes: vec![n],
            evidence: vec![],
            phone_nodes: 0,
            email_nodes: 0,
            photo_nodes: 0,
        })
    }
    fn labels(t: &[Task], g: &Graph) -> Vec<String> {
        t.iter().map(|x| crate::tasks::task_label(x, g)).collect()
    }

    #[test]
    fn cut_across_contacts_and_networks() {
        let g = g_dana();
        let t = tasks_for(&cut_dec(), &node_card("dana"), &g, now());
        assert_eq!(
            labels(&t, &g),
            vec![
                "Back up 1 original".to_string(),
                "Delete from Contacts".into(),
                "Unfriend on Facebook".into(),
                "Remove connection on LinkedIn".into(),
                "Unfollow on Instagram".into()
            ]
        );
        assert!(t[..2].iter().all(|x| x.mode == TaskMode::Background));
        assert!(t[2..].iter().all(|x| x.mode == TaskMode::NeedsUser));
    }
    #[test]
    fn already_removed_becomes_verify() {
        let d = dec(
            &node_card("bot"),
            Action::Cut {
                confirmed: true,
                report: false,
                already_removed_on: Some(Network::X),
            },
        );
        let t = tasks_for(&d, &node_card("bot"), &g_bot(), now());
        assert!(t
            .iter()
            .any(|x| matches!(x.kind, TaskKind::VerifyRemoval { .. })));
        assert!(!t.iter().any(|x| x.mode == TaskMode::NeedsUser));
    }
    #[test]
    fn cut_and_report_on_mastodon_is_background() {
        let d = dec(
            &node_card("m"),
            Action::Cut {
                confirmed: true,
                report: true,
                already_removed_on: None,
            },
        );
        let t = tasks_for(&d, &node_card("m"), &g_masto_bot(), now());
        assert!(t.iter().any(|x| matches!(
            x.kind,
            TaskKind::ApiReport {
                network: Network::Mastodon,
                ..
            }
        ) && x.mode == TaskMode::Background));
    }
    #[test]
    fn api_reported_bot_is_not_also_asked_to_report() {
        let d = dec(
            &node_card("m"),
            Action::Cut {
                confirmed: true,
                report: true,
                already_removed_on: None,
            },
        );
        for (g, net) in [
            (g_masto_bot(), "Mastodon"),
            (one_node(vec![bot_rec("b1", Network::Bluesky)]), "Bluesky"),
        ] {
            let t = tasks_for(&d, &node_card("m"), &g, now());
            assert_eq!(labels(&t, &g)[0], format!("Unfollow on {net}"));
            assert_eq!(t.len(), 2);
            assert!(matches!(t[1].kind, TaskKind::ApiReport { .. }));
            assert!(!t.iter().any(|x| matches!(
                x.kind,
                TaskKind::LinkOut {
                    action: LinkOutAction::BlockOrReport | LinkOutAction::Report,
                    ..
                }
            )));
        }
        // Without a report, the bot still gets the block-or-report link-out.
        let g = g_masto_bot();
        let t = tasks_for(&cut_dec(), &node_card("m"), &g, now());
        assert_eq!(
            labels(&t, &g),
            vec!["Block or report on Mastodon".to_string()]
        );
    }
    #[test]
    fn suspected_bot_gets_block_or_report() {
        let g = g_bot();
        let t = tasks_for(&cut_dec(), &node_card("bot"), &g, now());
        assert_eq!(labels(&t, &g), vec!["Block or report on X".to_string()]);
    }
    #[test]
    fn partial_combine_orders_backup_combine_delete_link() {
        let g = g_rosa();
        let card = merge_card_rosa();
        let d = dec(
            &card,
            Action::SamePerson(MergeResolution::Combine {
                chosen: vec![RecordId("r1".into()), RecordId("r2".into())],
                keep_in: acct("icloud", "iCloud", false),
            }),
        );
        let t = tasks_for(&d, &card, &g, now());
        assert_eq!(
            labels(&t, &g),
            vec![
                "Back up 2 originals".to_string(),
                "Combine fields into iCloud".into(),
                "Delete copy from Google (personal)".into(),
                "Link Exchange (work) copy in Social-Scissors".into()
            ]
        );
    }
    #[test]
    fn combine_and_its_copy_deletes_carry_the_decision_time_versions() {
        let mut g = g_rosa();
        for (r, v) in [("r1", 11), ("r2", 22)] {
            let mut rec = g.record(&RecordId(r.into())).unwrap().clone();
            rec.version = v;
            g.insert_record(rec);
        }
        let card = merge_card_rosa();
        let d = dec(
            &card,
            Action::SamePerson(MergeResolution::Combine {
                chosen: vec![RecordId("r1".into()), RecordId("r2".into())],
                keep_in: acct("icloud", "iCloud", false),
            }),
        );
        let t = tasks_for(&d, &card, &g, now());
        let versions = t.iter().find_map(|x| match &x.kind {
            TaskKind::CombineContacts { versions, .. } => Some(versions.clone()),
            _ => None,
        });
        assert_eq!(
            versions,
            Some(vec![
                (RecordId("r1".into()), 11),
                (RecordId("r2".into()), 22)
            ])
        );
        let copy = t.iter().find_map(|x| match &x.kind {
            TaskKind::DeleteContact {
                record, version, ..
            } => Some((record.clone(), *version)),
            _ => None,
        });
        assert_eq!(copy, Some((RecordId("r2".into()), 22)));
    }
    #[test]
    fn plain_soft_link_label() {
        let g = g_rosa();
        let card = merge_card_rosa();
        let d = dec(&card, Action::SamePerson(MergeResolution::SoftLink));
        let t = tasks_for(&d, &card, &g, now());
        assert_eq!(
            labels(&t, &g),
            vec!["Link all records in Social-Scissors".to_string()]
        );
    }
    #[test]
    fn read_only_contact_cut_needs_user() {
        let g = g_read_only();
        let t = tasks_for(&cut_dec(), &node_card("ro"), &g, now());
        assert_eq!(t[0].mode, TaskMode::NeedsUser);
        assert_eq!(
            labels(&t, &g),
            vec!["Remove from Work (read-only here)".to_string()]
        );
    }
    #[test]
    fn whatsapp_makes_no_tasks_and_telegram_is_background() {
        let g = one_node(vec![
            net("w", Network::WhatsApp),
            net("t", Network::Telegram),
        ]);
        let t = tasks_for(&cut_dec(), &node_card(""), &g, now());
        assert_eq!(labels(&t, &g), vec!["Delete Telegram contact".to_string()]);
        assert_eq!(t[0].mode, TaskMode::Background);
    }
    #[test]
    fn discord_and_reddit_split_by_group() {
        let mut ds = net("ds", Network::Discord);
        ds.is_group = true;
        let mut rr = net("rr", Network::Reddit);
        rr.is_group = true;
        let g = one_node(vec![
            ds,
            net("df", Network::Discord),
            rr,
            net("ru", Network::Reddit),
        ]);
        let t = tasks_for(&cut_dec(), &node_card(""), &g, now());
        assert_eq!(
            labels(&t, &g),
            vec![
                "Leave server in Discord".to_string(),
                "Remove friend on Discord".into(),
                "Leave community on Reddit".into(),
                "Remove friend on Reddit".into()
            ]
        );
    }
    #[test]
    fn later_and_check_make_no_tasks() {
        let g = g_dana();
        let c = node_card("dana");
        assert!(tasks_for(&dec(&c, Action::Later), &c, &g, now()).is_empty());
        assert!(tasks_for(&dec(&c, Action::Check), &c, &g, now()).is_empty());
    }
    #[test]
    fn cut_contact_queues_backup_then_delete() {
        let g = g_dana();
        let t = tasks_for(&cut_dec(), &node_card("dana"), &g, now());
        assert_eq!(
            t[0].kind,
            TaskKind::Backup {
                records: vec![RecordId("c1".into())]
            }
        );
        assert_eq!(t[0].mode, TaskMode::Background);
        assert_eq!(
            t[1].kind,
            TaskKind::DeleteContact {
                record: RecordId("c1".into()),
                combine_copy: false,
                // The version the decision was made against (§11.1).
                version: g.record(&RecordId("c1".into())).unwrap().version,
            }
        );
        assert!(t.iter().all(|x| x.decision == cut_dec().id));
        let backups = t
            .iter()
            .filter(|x| matches!(x.kind, TaskKind::Backup { .. }))
            .count();
        assert_eq!(backups, 1);
    }
    #[test]
    fn cut_node_with_two_contact_records_backs_up_both_once() {
        let g = one_node(vec![
            contact("c1", acct("a", "iCloud", false)),
            net("fb", Network::Facebook),
            contact("c2", acct("b", "Google", false)),
        ]);
        let t = tasks_for(&cut_dec(), &node_card(""), &g, now());
        let backups: Vec<&Task> = t
            .iter()
            .filter(|x| matches!(x.kind, TaskKind::Backup { .. }))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(
            backups[0].kind,
            TaskKind::Backup {
                records: vec![RecordId("c1".into()), RecordId("c2".into())]
            }
        );
        assert!(matches!(t[0].kind, TaskKind::Backup { .. }));
        let deletes = t
            .iter()
            .filter(|x| matches!(x.kind, TaskKind::DeleteContact { .. }))
            .count();
        assert_eq!(deletes, 2);
    }
    #[test]
    fn read_only_and_network_records_get_no_backup() {
        for g in [
            g_read_only(),
            g_bot(),
            one_node(vec![
                net("w", Network::WhatsApp),
                net("t", Network::Telegram),
            ]),
        ] {
            let t = tasks_for(&cut_dec(), &node_card(""), &g, now());
            assert!(!t.iter().any(|x| matches!(x.kind, TaskKind::Backup { .. })));
        }
        // A read-only contact beside a writable one: only the writable one is backed up.
        let g = one_node(vec![
            contact("ro1", acct("ro", "Work", true)),
            contact("c1", acct("a", "iCloud", false)),
        ]);
        let t = tasks_for(&cut_dec(), &node_card(""), &g, now());
        assert_eq!(
            t[0].kind,
            TaskKind::Backup {
                records: vec![RecordId("c1".into())]
            }
        );
    }
    #[test]
    fn combine_backup_covers_only_its_contact_records() {
        let g = one_node(vec![
            contact("r1", acct("icloud", "iCloud", false)),
            net("fb", Network::Facebook),
            contact("r2", acct("google", "Google (personal)", false)),
        ]);
        let card = Card::Node {
            node: g.node_of(&RecordId("r1".into())).unwrap().clone(),
            kind: CardKind::Stale,
        };
        let d = dec(
            &card,
            Action::SamePerson(MergeResolution::Combine {
                chosen: vec![
                    RecordId("r1".into()),
                    RecordId("fb".into()),
                    RecordId("r2".into()),
                ],
                keep_in: acct("icloud", "iCloud", false),
            }),
        );
        let t = tasks_for(&d, &card, &g, now());
        assert_eq!(
            t[0].kind,
            TaskKind::Backup {
                records: vec![RecordId("r1".into()), RecordId("r2".into())]
            }
        );
    }
    #[test]
    fn task_ids_are_deterministic_and_32_hex() {
        let g = g_dana();
        let a = tasks_for(&cut_dec(), &node_card("dana"), &g, now());
        let b = tasks_for(&cut_dec(), &node_card("dana"), &g, now());
        assert_eq!(a[0].id, b[0].id);
        assert_ne!(a[0].id, a[1].id);
        assert_eq!(a[0].id.0.len(), 32);
    }
}

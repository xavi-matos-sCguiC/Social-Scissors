//! Exact user-facing labels for tasks.

use super::types::{LinkOutAction, Task, TaskKind};
use crate::graph::Graph;
use crate::model::{RecordId, Source};

/// Where a record lives, as the user knows it: the Contacts account or the network.
fn account_of(g: &Graph, r: &RecordId) -> String {
    match g.record(r).map(|r| &r.source) {
        Some(Source::Contacts(a)) => a.display.clone(),
        Some(Source::Network(n)) => n.display().to_string(),
        None => "Contacts".to_string(),
    }
}

pub fn task_label(t: &Task, g: &Graph) -> String {
    match &t.kind {
        TaskKind::Backup { records } if records.len() == 1 => "Back up 1 original".to_string(),
        TaskKind::Backup { records } => format!("Back up {} originals", records.len()),
        TaskKind::DeleteContact {
            record,
            combine_copy: true,
            ..
        } => format!("Delete copy from {}", account_of(g, record)),
        TaskKind::DeleteContact { .. } => "Delete from Contacts".to_string(),
        TaskKind::RestoreContact { .. } => "Restore to Contacts from backup".to_string(),
        TaskKind::CombineContacts { into, .. } => format!("Combine fields into {}", into.display),
        TaskKind::PlatformLink { .. } => "Link contacts together on your device".to_string(),
        TaskKind::SoftLink { leftover, .. } => {
            if leftover.is_empty() {
                "Link all records in Social-Scissors".to_string()
            } else {
                let accounts: Vec<String> = leftover.iter().map(|r| account_of(g, r)).collect();
                format!("Link {} copy in Social-Scissors", accounts.join(", "))
            }
        }
        TaskKind::DeleteTelegramContact { .. } => "Delete Telegram contact".to_string(),
        TaskKind::ApiReport { network, .. } => format!("Report on {}", network.display()),
        TaskKind::LinkOut {
            network, action, ..
        } => {
            let n = network.display();
            match action {
                LinkOutAction::Unfriend => format!("Unfriend on {n}"),
                LinkOutAction::Unfollow => format!("Unfollow on {n}"),
                LinkOutAction::RemoveConnection => format!("Remove connection on {n}"),
                LinkOutAction::RemoveFriend => format!("Remove friend on {n}"),
                LinkOutAction::LeaveServer => format!("Leave server in {n}"),
                LinkOutAction::LeaveCommunity => format!("Leave community on {n}"),
                LinkOutAction::BlockOrReport => format!("Block or report on {n}"),
                LinkOutAction::Report => format!("Report on {n}"),
                LinkOutAction::Refollow => format!("Follow again on {n}"),
            }
        }
        TaskKind::ManualContactRemoval { account, .. } => {
            format!("Remove from {} (read-only here)", account.display)
        }
        TaskKind::VerifyRemoval { network, .. } => {
            format!("Verify removal on {} at next sync", network.display())
        }
        TaskKind::MarkKept { .. } => "Mark as kept".to_string(),
        TaskKind::MarkSeparate { .. } => "Mark as different people".to_string(),
        TaskKind::SaveAnswer { .. } => "Save how often you contact them".to_string(),
    }
}

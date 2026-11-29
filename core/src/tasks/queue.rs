//! The task queue: state machine, retries, claims, preconditions and Undo.

use super::generate::task_id;
use super::types::{
    LinkOutAction, Task, TaskError, TaskId, TaskKind, TaskMode, TaskState, WaitReason,
};
use crate::config::{RETRY_BASE_SECS, RETRY_MAX_ATTEMPTS};
use crate::decisions::DecisionId;
use crate::graph::Graph;
use crate::model::{DeviceId, RecordId};
use crate::time::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Precondition {
    Ok,
    AlreadyGone,
    Changed,
}

/// The app implements this by re-reading the record right before a destructive step.
pub trait PreconditionCheck {
    fn check(&self, t: &Task) -> Precondition;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClaimOutcome {
    Run,
    AlreadyDone,
    StoppedForVerification,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueueError {
    #[error("task {0:?} cannot be claimed in its current state")]
    NotClaimable(TaskId),
    #[error("unknown task {0:?}")]
    UnknownTask(TaskId),
    #[error("task {0:?} is not in a state that allows this")]
    WrongState(TaskId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessingPlan {
    pub background: Vec<TaskId>,
    pub user_serial: Vec<TaskId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UndoOutcome {
    pub new_tasks: Vec<Task>,
    pub still_running: Vec<TaskId>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Queue {
    tasks: Vec<Task>,
    processing: bool,
}

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }

    fn find_mut(&mut self, id: &TaskId) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| &t.id == id)
    }

    fn find_in(
        &mut self,
        id: &TaskId,
        allowed: fn(&TaskState) -> bool,
    ) -> Result<&mut Task, QueueError> {
        let t = self
            .find_mut(id)
            .ok_or_else(|| QueueError::UnknownTask(id.clone()))?;
        if allowed(&t.state) {
            Ok(t)
        } else {
            Err(QueueError::WrongState(id.clone()))
        }
    }

    pub fn enqueue(&mut self, ts: Vec<Task>) {
        self.tasks.extend(ts);
    }

    /// Starts processing: all pending Background tasks may run in parallel;
    /// NeedsUser tasks run one at a time, oldest first.
    pub fn start_processing(&mut self, _device: &DeviceId) -> ProcessingPlan {
        self.processing = true;
        let ids = |f: &dyn Fn(&Task) -> bool| -> Vec<TaskId> {
            self.tasks
                .iter()
                .filter(|t| f(t))
                .map(|t| t.id.clone())
                .collect()
        };
        ProcessingPlan {
            background: ids(&|t| t.mode == TaskMode::Background && t.state == TaskState::Pending),
            user_serial: ids(&|t| {
                t.mode == TaskMode::NeedsUser
                    && matches!(t.state, TaskState::Pending | TaskState::Opened)
            }),
        }
    }

    pub fn current_user_task(&self) -> Option<&Task> {
        if !self.processing {
            return None;
        }
        self.tasks.iter().find(|t| {
            t.mode == TaskMode::NeedsUser
                && matches!(t.state, TaskState::Pending | TaskState::Opened)
        })
    }

    pub fn claim_and_check(
        &mut self,
        id: &TaskId,
        device: &DeviceId,
        pc: &dyn PreconditionCheck,
    ) -> Result<ClaimOutcome, QueueError> {
        let task = self
            .find_mut(id)
            .ok_or_else(|| QueueError::UnknownTask(id.clone()))?;
        let prev = match task.state {
            TaskState::Pending | TaskState::Waiting(_) => 0,
            TaskState::RetryAt { attempt, .. } => attempt,
            _ => return Err(QueueError::NotClaimable(id.clone())),
        };
        task.state = TaskState::Claimed {
            device: device.clone(),
        };
        let (state, outcome) = match pc.check(task) {
            Precondition::AlreadyGone => (TaskState::Done, ClaimOutcome::AlreadyDone),
            Precondition::Changed => (TaskState::Cancelled, ClaimOutcome::StoppedForVerification),
            Precondition::Ok => (
                TaskState::Running {
                    attempt: prev.saturating_add(1),
                },
                ClaimOutcome::Run,
            ),
        };
        task.state = state;
        Ok(outcome)
    }

    pub fn on_success(&mut self, id: &TaskId) -> Result<(), QueueError> {
        self.find_in(id, |s| matches!(s, TaskState::Running { .. }))?
            .state = TaskState::Done;
        Ok(())
    }

    pub fn on_error(
        &mut self,
        id: &TaskId,
        e: TaskError,
        now: Timestamp,
        jitter: f64,
    ) -> Result<(), QueueError> {
        let task = self.find_in(id, |s| matches!(s, TaskState::Running { .. }))?;
        let TaskState::Running { attempt } = task.state else {
            unreachable!("find_in only allows Running")
        };
        let couldnt = |reason: String| TaskState::CouldntFinish { reason };
        task.state = match e {
            TaskError::Offline => TaskState::Waiting(WaitReason::Connection),
            TaskError::Transient => {
                if u32::from(attempt) > RETRY_MAX_ATTEMPTS {
                    couldnt("Couldn't finish".into())
                } else {
                    let secs =
                        RETRY_BASE_SECS as f64 * 2f64.powi(i32::from(attempt) - 1) * (1.0 + jitter);
                    TaskState::RetryAt {
                        attempt,
                        at: Timestamp(now.0 + secs.round() as i64),
                    }
                }
            }
            TaskError::RateLimited { retry_after_secs } => TaskState::RetryAt {
                attempt: attempt.saturating_sub(1),
                at: Timestamp(now.0 + retry_after_secs),
            },
            TaskError::AuthExpired(n) => TaskState::Waiting(WaitReason::SignIn(n)),
            TaskError::Forbidden(n) => couldnt(format!("{} no longer allows this", n.display())),
            TaskError::NotFound => match task.kind {
                TaskKind::DeleteContact { .. }
                | TaskKind::LinkOut { .. }
                | TaskKind::DeleteTelegramContact { .. }
                | TaskKind::ManualContactRemoval { .. } => TaskState::Done,
                _ => couldnt("Not found".into()),
            },
            TaskError::UnknownOutcome => match task.kind {
                TaskKind::ApiReport { .. } => TaskState::SentUnconfirmed,
                _ => TaskState::Pending,
            },
            TaskError::ChangedSinceDecision => TaskState::Cancelled,
            TaskError::PermissionDenied => TaskState::Waiting(WaitReason::Permission),
        };
        Ok(())
    }

    pub fn mark_opened(&mut self, id: &TaskId) -> Result<(), QueueError> {
        self.find_in(id, |s| matches!(s, TaskState::Pending))?.state = TaskState::Opened;
        Ok(())
    }

    pub fn mark_done(&mut self, id: &TaskId) -> Result<(), QueueError> {
        self.find_in(id, |s| matches!(s, TaskState::Pending | TaskState::Opened))?
            .state = TaskState::Done;
        Ok(())
    }

    pub fn mark_skipped(&mut self, id: &TaskId) -> Result<(), QueueError> {
        self.find_in(id, |s| matches!(s, TaskState::Pending | TaskState::Opened))?
            .state = TaskState::Skipped;
        Ok(())
    }

    /// After a restart, anything left running or claimed is re-checked on the next claim.
    /// A report left running may already have been sent and can't be checked,
    /// so it is never resent automatically (§11.2): it becomes "Sent, not confirmed".
    pub fn recover_after_restart(&mut self) {
        for t in &mut self.tasks {
            match t.state {
                TaskState::Running { .. } if matches!(t.kind, TaskKind::ApiReport { .. }) => {
                    t.state = TaskState::SentUnconfirmed
                }
                TaskState::Running { attempt } => {
                    t.state = TaskState::RetryAt {
                        attempt,
                        at: Timestamp(0),
                    }
                }
                TaskState::Claimed { .. } => t.state = TaskState::Pending,
                _ => {}
            }
        }
    }

    pub fn due_retries(&self, now: Timestamp) -> Vec<TaskId> {
        self.tasks
            .iter()
            .filter(|t| matches!(t.state, TaskState::RetryAt { at, .. } if at <= now))
            .map(|t| t.id.clone())
            .collect()
    }

    /// Tasks that need the user: every `CouldntFinish`, plus one representative
    /// per distinct sign-in network and one for permission.
    pub fn needs_attention(&self) -> Vec<&Task> {
        let mut seen: Vec<WaitReason> = vec![];
        let mut out = vec![];
        for t in &self.tasks {
            match &t.state {
                TaskState::CouldntFinish { .. } => out.push(t),
                TaskState::Waiting(r @ (WaitReason::SignIn(_) | WaitReason::Permission))
                    if !seen.contains(r) =>
                {
                    seen.push(r.clone());
                    out.push(t);
                }
                _ => {}
            }
        }
        out
    }

    /// Cancels the decision's unfinished tasks and queues restore tasks for
    /// finished ones. Running tasks are left alone and reported back.
    pub fn undo(&mut self, decision: &DecisionId, _g: &Graph) -> UndoOutcome {
        let mut restores: Vec<(TaskKind, TaskMode)> = vec![];
        let mut still_running = vec![];
        for t in self.tasks.iter_mut().filter(|t| &t.decision == decision) {
            match &t.state {
                TaskState::Pending
                | TaskState::RetryAt { .. }
                | TaskState::Waiting(_)
                | TaskState::Claimed { .. }
                | TaskState::Opened => t.state = TaskState::Cancelled,
                TaskState::Running { .. } => still_running.push(t.id.clone()),
                TaskState::Done => match &t.kind {
                    TaskKind::DeleteContact { record, .. } => restores.push((
                        TaskKind::RestoreContact {
                            record: record.clone(),
                        },
                        TaskMode::Background,
                    )),
                    TaskKind::CombineContacts { records, .. } => {
                        for r in records {
                            restores.push((
                                TaskKind::RestoreContact { record: r.clone() },
                                TaskMode::Background,
                            ));
                        }
                    }
                    TaskKind::LinkOut {
                        record,
                        network,
                        action:
                            LinkOutAction::Unfollow
                            | LinkOutAction::Unfriend
                            | LinkOutAction::RemoveConnection
                            | LinkOutAction::RemoveFriend,
                        link,
                    } => restores.push((
                        TaskKind::LinkOut {
                            record: record.clone(),
                            network: *network,
                            action: LinkOutAction::Refollow,
                            link: link.clone(),
                        },
                        TaskMode::NeedsUser,
                    )),
                    _ => {}
                },
                _ => {}
            }
        }
        let mut new_tasks: Vec<Task> = vec![];
        let mut n = 0usize;
        for (kind, mode) in restores {
            // Skip restores already queued (a repeated undo after tasks settled).
            let dup = |t: &Task| {
                &t.decision == decision && t.kind == kind && t.state != TaskState::Cancelled
            };
            if self.tasks.iter().chain(new_tasks.iter()).any(dup) {
                continue;
            }
            let mut id = task_id(decision, 1000 + n);
            while self
                .tasks
                .iter()
                .chain(new_tasks.iter())
                .any(|t| t.id == id)
            {
                n += 1;
                id = task_id(decision, 1000 + n);
            }
            n += 1;
            new_tasks.push(Task {
                id,
                decision: decision.clone(),
                kind,
                mode,
                state: TaskState::Pending,
            });
        }
        self.tasks.extend(new_tasks.iter().cloned());
        UndoOutcome {
            new_tasks,
            still_running,
        }
    }

    /// A re-read confirmed the record is gone: its unfinished removal tasks
    /// (the same kinds `NotFound` completes) become `Done`. Returns how many.
    pub fn mark_verified(&mut self, r: &RecordId) -> usize {
        let mut n = 0;
        for t in &mut self.tasks {
            let removes = match &t.kind {
                TaskKind::DeleteContact { record, .. }
                | TaskKind::LinkOut { record, .. }
                | TaskKind::DeleteTelegramContact { record }
                | TaskKind::ManualContactRemoval { record, .. } => record == r,
                _ => false,
            };
            let open = matches!(
                t.state,
                TaskState::Pending
                    | TaskState::RetryAt { .. }
                    | TaskState::Waiting(_)
                    | TaskState::Opened
            );
            if removes && open {
                t.state = TaskState::Done;
                n += 1;
            }
        }
        n
    }

    pub fn pending_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| {
                !matches!(
                    t.state,
                    TaskState::Done
                        | TaskState::Cancelled
                        | TaskState::Skipped
                        | TaskState::SentUnconfirmed
                        | TaskState::CouldntFinish { .. }
                )
            })
            .count()
    }

    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountRef, Network};

    struct Always(Precondition);
    impl PreconditionCheck for Always {
        fn check(&self, _: &Task) -> Precondition {
            self.0
        }
    }

    fn dev() -> DeviceId {
        DeviceId("phone".into())
    }
    fn now() -> Timestamp {
        Timestamp(1_000_000)
    }
    fn dana_decision() -> DecisionId {
        DecisionId("dana".into())
    }
    fn g_dana() -> Graph {
        Graph::default()
    }
    fn rid(s: &str) -> RecordId {
        RecordId(s.into())
    }
    fn mk(i: usize, kind: TaskKind, mode: TaskMode) -> Task {
        Task {
            id: task_id(&dana_decision(), i),
            decision: dana_decision(),
            kind,
            mode,
            state: TaskState::Pending,
        }
    }
    fn link_out(i: usize, net: Network) -> Task {
        mk(
            i,
            TaskKind::LinkOut {
                record: rid(&format!("r{i}")),
                network: net,
                action: LinkOutAction::Unfollow,
                link: None,
            },
            TaskMode::NeedsUser,
        )
    }
    fn queue_of(ts: Vec<Task>) -> Queue {
        let mut q = Queue::new();
        q.enqueue(ts);
        q
    }
    /// 1 Background delete plus 3 NeedsUser link-outs, in that order.
    fn queue_with_dana_cut() -> Queue {
        queue_of(vec![
            mk(
                0,
                TaskKind::DeleteContact {
                    record: rid("r0"),
                    combine_copy: false,
                },
                TaskMode::Background,
            ),
            link_out(1, Network::Instagram),
            link_out(2, Network::X),
            link_out(3, Network::LinkedIn),
        ])
    }
    fn one_delete() -> Queue {
        queue_of(vec![mk(
            0,
            TaskKind::DeleteContact {
                record: rid("r0"),
                combine_copy: false,
            },
            TaskMode::Background,
        )])
    }
    fn one_task() -> Queue {
        queue_of(vec![mk(
            0,
            TaskKind::CombineContacts {
                into: AccountRef {
                    id: "acct".into(),
                    display: "Acct".into(),
                    read_only: false,
                    also_in: String::new(),
                },
                records: vec![rid("r0")],
            },
            TaskMode::Background,
        )])
    }
    fn one_api_report() -> Queue {
        queue_of(vec![mk(
            0,
            TaskKind::ApiReport {
                record: rid("r0"),
                network: Network::Telegram,
            },
            TaskMode::Background,
        )])
    }
    fn all_ids(q: &Queue) -> Vec<TaskId> {
        q.tasks().iter().map(|t| t.id.clone()).collect()
    }
    fn first(q: &Queue) -> TaskId {
        all_ids(q).remove(0)
    }
    fn state(q: &Queue, id: &TaskId) -> TaskState {
        q.tasks()
            .iter()
            .find(|t| &t.id == id)
            .unwrap()
            .state
            .clone()
    }
    fn claim(q: &mut Queue, id: &TaskId) {
        q.claim_and_check(id, &dev(), &Always(Precondition::Ok))
            .unwrap();
    }
    fn succeed(q: &mut Queue, id: &TaskId) {
        claim(q, id);
        q.on_success(id).unwrap();
    }

    #[test]
    fn processing_plan_splits_background_and_user() {
        let mut q = queue_with_dana_cut();
        let p = q.start_processing(&dev());
        assert_eq!(p.background.len(), 1);
        assert_eq!(p.user_serial.len(), 3);
        assert_eq!(q.current_user_task().unwrap().id, p.user_serial[0]);
    }
    #[test]
    fn transient_backs_off_then_gives_up() {
        let mut q = one_task();
        let id = first(&q);
        let mut t = Timestamp(0);
        for a in 1..=6 {
            claim(&mut q, &id);
            q.on_error(&id, TaskError::Transient, t, 0.0).unwrap();
            if let TaskState::RetryAt { at, .. } = state(&q, &id) {
                assert_eq!(at.0 - t.0, 60 * 2i64.pow(a - 1));
                t = at;
            } else {
                panic!()
            }
        }
        claim(&mut q, &id);
        q.on_error(&id, TaskError::Transient, t, 0.0).unwrap();
        assert!(matches!(state(&q, &id), TaskState::CouldntFinish { .. }));
    }
    #[test]
    fn rate_limit_does_not_consume_attempt() {
        let mut q = one_task();
        let id = first(&q);
        claim(&mut q, &id);
        q.on_error(
            &id,
            TaskError::RateLimited {
                retry_after_secs: 30,
            },
            Timestamp(0),
            0.0,
        )
        .unwrap();
        assert!(matches!(
            state(&q, &id),
            TaskState::RetryAt {
                attempt: 0,
                at: Timestamp(30)
            }
        ));
    }
    #[test]
    fn not_found_on_delete_counts_as_done() {
        let mut q = one_delete();
        let id = first(&q);
        claim(&mut q, &id);
        q.on_error(&id, TaskError::NotFound, now(), 0.0).unwrap();
        assert_eq!(state(&q, &id), TaskState::Done);
    }
    #[test]
    fn unknown_outcome_on_report_never_retries() {
        let mut q = one_api_report();
        let id = first(&q);
        claim(&mut q, &id);
        q.on_error(&id, TaskError::UnknownOutcome, now(), 0.0)
            .unwrap();
        assert_eq!(state(&q, &id), TaskState::SentUnconfirmed);
        assert!(q.due_retries(Timestamp(i64::MAX)).is_empty());
    }
    #[test]
    fn precondition_already_gone_short_circuits() {
        let mut q = one_delete();
        let id = first(&q);
        assert_eq!(
            q.claim_and_check(&id, &dev(), &Always(Precondition::AlreadyGone))
                .unwrap(),
            ClaimOutcome::AlreadyDone
        );
    }
    #[test]
    fn precondition_changed_stops_for_verification() {
        let mut q = one_delete();
        let id = first(&q);
        assert_eq!(
            q.claim_and_check(&id, &dev(), &Always(Precondition::Changed))
                .unwrap(),
            ClaimOutcome::StoppedForVerification
        );
        assert_eq!(state(&q, &id), TaskState::Cancelled);
    }
    #[test]
    fn double_claim_rejected() {
        let mut q = one_delete();
        let id = first(&q);
        claim(&mut q, &id);
        assert!(q
            .claim_and_check(&id, &dev(), &Always(Precondition::Ok))
            .is_err());
    }
    #[test]
    fn undo_with_mixed_states_cancels_pending_and_restores_done() {
        let mut q = queue_with_dana_cut();
        let ids = all_ids(&q);
        succeed(&mut q, &ids[0]);
        q.mark_opened(&ids[1]).unwrap();
        let out = q.undo(&dana_decision(), &g_dana());
        assert!(out
            .new_tasks
            .iter()
            .any(|t| matches!(t.kind, TaskKind::RestoreContact { .. })));
        assert_eq!(state(&q, &ids[1]), TaskState::Cancelled);
        assert_eq!(state(&q, &ids[2]), TaskState::Cancelled);
        assert_eq!(state(&q, &ids[0]), TaskState::Done);
    }

    // Additional coverage beyond the brief.
    #[test]
    fn current_user_task_is_none_before_processing() {
        let q = queue_with_dana_cut();
        assert!(q.current_user_task().is_none());
    }
    #[test]
    fn needs_attention_dedupes_sign_in_by_network() {
        let mut q = queue_with_dana_cut();
        let ids = all_ids(&q);
        for i in [1, 2] {
            claim(&mut q, &ids[i]);
            q.on_error(
                &ids[i],
                TaskError::AuthExpired(Network::Instagram),
                now(),
                0.0,
            )
            .unwrap();
        }
        claim(&mut q, &ids[3]);
        q.on_error(&ids[3], TaskError::Forbidden(Network::LinkedIn), now(), 0.0)
            .unwrap();
        assert_eq!(q.needs_attention().len(), 2);
        assert_eq!(
            state(&q, &ids[3]),
            TaskState::CouldntFinish {
                reason: "LinkedIn no longer allows this".into()
            }
        );
        assert_eq!(q.pending_count(), 3);
    }
    #[test]
    fn undo_restores_link_out_and_reports_running() {
        let mut q = queue_with_dana_cut();
        let ids = all_ids(&q);
        succeed(&mut q, &ids[1]);
        claim(&mut q, &ids[0]);
        let out = q.undo(&dana_decision(), &g_dana());
        assert_eq!(out.still_running, vec![ids[0].clone()]);
        assert!(out.new_tasks.iter().any(|t| matches!(
            t.kind,
            TaskKind::LinkOut {
                action: LinkOutAction::Refollow,
                ..
            }
        ) && t.mode == TaskMode::NeedsUser));
        assert_eq!(q.tasks().len(), 5);
    }
    #[test]
    fn retry_after_rate_limit_claims_with_next_attempt() {
        let mut q = one_task();
        let id = first(&q);
        claim(&mut q, &id);
        q.on_error(&id, TaskError::Transient, Timestamp(0), 0.0)
            .unwrap();
        assert_eq!(q.due_retries(Timestamp(60)), vec![id.clone()]);
        claim(&mut q, &id);
        assert_eq!(state(&q, &id), TaskState::Running { attempt: 2 });
    }

    #[test]
    fn late_error_after_undo_stays_cancelled() {
        let mut q = one_delete();
        let id = first(&q);
        claim(&mut q, &id);
        q.undo(&dana_decision(), &g_dana());
        // The running task is left alone by undo; cancel it as the app would on settle.
        q.on_error(&id, TaskError::ChangedSinceDecision, now(), 0.0)
            .unwrap();
        assert_eq!(state(&q, &id), TaskState::Cancelled);
        assert!(q
            .on_error(&id, TaskError::UnknownOutcome, now(), 0.0)
            .is_err());
        assert_eq!(state(&q, &id), TaskState::Cancelled);
        assert!(q.on_success(&id).is_err());
        assert_eq!(state(&q, &id), TaskState::Cancelled);
    }
    #[test]
    fn transient_on_sent_unconfirmed_is_rejected() {
        let mut q = one_api_report();
        let id = first(&q);
        claim(&mut q, &id);
        q.on_error(&id, TaskError::UnknownOutcome, now(), 0.0)
            .unwrap();
        assert!(q.on_error(&id, TaskError::Transient, now(), 0.0).is_err());
        assert_eq!(state(&q, &id), TaskState::SentUnconfirmed);
    }
    #[test]
    fn mark_done_on_cancelled_is_rejected() {
        let mut q = queue_with_dana_cut();
        let ids = all_ids(&q);
        q.undo(&dana_decision(), &g_dana());
        assert!(q.mark_done(&ids[1]).is_err());
        assert!(q.mark_skipped(&ids[1]).is_err());
        assert!(q.mark_opened(&ids[1]).is_err());
        assert_eq!(state(&q, &ids[1]), TaskState::Cancelled);
    }
    #[test]
    fn running_task_recovers_after_restart() {
        let mut q = queue_with_dana_cut();
        let ids = all_ids(&q);
        claim(&mut q, &ids[0]);
        q.on_error(&ids[0], TaskError::Transient, Timestamp(0), 0.0)
            .unwrap();
        claim(&mut q, &ids[0]);
        q.start_processing(&dev());
        q.tasks[1].state = TaskState::Claimed { device: dev() };
        q.recover_after_restart();
        assert_eq!(
            state(&q, &ids[0]),
            TaskState::RetryAt {
                attempt: 2,
                at: Timestamp(0)
            }
        );
        assert_eq!(state(&q, &ids[1]), TaskState::Pending);
        assert_eq!(q.due_retries(Timestamp(0)), vec![ids[0].clone()]);
        claim(&mut q, &ids[0]);
        assert_eq!(state(&q, &ids[0]), TaskState::Running { attempt: 3 });
    }

    #[test]
    fn running_report_is_never_resent_after_restart() {
        let mut q = one_api_report();
        let id = first(&q);
        claim(&mut q, &id);
        q.recover_after_restart();
        assert_eq!(state(&q, &id), TaskState::SentUnconfirmed);
        assert!(q.due_retries(Timestamp(i64::MAX)).is_empty());
        assert!(q.start_processing(&dev()).background.is_empty());
        assert!(q
            .claim_and_check(&id, &dev(), &Always(Precondition::Ok))
            .is_err());
    }

    #[test]
    fn mark_verified_completes_open_removals_of_that_record_only() {
        let mut q = queue_with_dana_cut();
        // r1 link-out opened, r0 delete waiting for a retry; r2 belongs to someone else.
        q.mark_opened(&task_id(&dana_decision(), 1)).unwrap();
        q.tasks[0].state = TaskState::RetryAt {
            attempt: 1,
            at: now(),
        };
        assert_eq!(q.mark_verified(&rid("r0")), 1);
        assert_eq!(q.mark_verified(&rid("r1")), 1);
        assert_eq!(q.tasks[0].state, TaskState::Done);
        assert_eq!(q.tasks[1].state, TaskState::Done);
        assert_eq!(q.tasks[2].state, TaskState::Pending);
        // Already done: nothing more to mark.
        assert_eq!(q.mark_verified(&rid("r0")), 0);
        // Running tasks are left to finish on their own.
        q.tasks[2].state = TaskState::Running { attempt: 1 };
        assert_eq!(q.mark_verified(&rid("r2")), 0);
    }
}

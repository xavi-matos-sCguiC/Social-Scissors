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
use std::collections::BTreeSet;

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
    /// The task's decision was undone and the re-check found nothing to
    /// reverse: the task is cancelled without running.
    Undone,
    /// A delete or combine held until the steps that protect the contacts
    /// have succeeded: the backup, and for a combine's copy deletes also the
    /// combine (`Queue::hold` says which). Nothing changed: it is offered
    /// in a later plan once they have.
    WaitingForBackup,
}

/// Why a delete or combine may not run yet. Each step that protects the
/// contacts must have succeeded first: the backup, and for a combine's copy
/// deletes, the combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hold {
    WaitingForBackup,
    /// The backup ended without making a copy: this never runs.
    BackupFailed,
    WaitingForCombine,
    /// The combine ended without succeeding: this copy delete never runs.
    CombineFailed,
    /// No backup of the same decision lists this task's contacts: nothing
    /// protects them, so this never runs.
    MissingBackup,
    /// A combine's copy delete whose decision has no combine: this never runs.
    MissingCombine,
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
    /// Tasks of undone decisions whose outcome is unknown: claim each to
    /// re-check it (it never runs).
    pub recheck: Vec<TaskId>,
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
    /// Decisions that were undone. Their original tasks never run again.
    #[serde(default)]
    undone: BTreeSet<DecisionId>,
    /// Restore tasks queued by an undo. They share the undone decision's id
    /// but are the undo's own work, so they run normally.
    #[serde(default)]
    compensations: BTreeSet<TaskId>,
    /// Backups and combines that finished through `on_success`. Only these
    /// release the deletes and combines they guard: no other path to `Done`
    /// means a copy was made.
    #[serde(default)]
    succeeded: BTreeSet<TaskId>,
    /// Deletes and combines whose records a re-read found at another
    /// version than the decision saw (`mark_changed`): the next claim stops
    /// them whatever the app's check says (§11.1).
    #[serde(default)]
    changed: BTreeSet<TaskId>,
}

fn is_unfinished(s: &TaskState) -> bool {
    !s.is_settled()
}

/// A delete or combine of contacts: it may run only after the steps that
/// protect the contacts succeeded (see `Queue::hold`).
fn is_guarded_kind(k: &TaskKind) -> bool {
    matches!(
        k,
        TaskKind::DeleteContact { .. } | TaskKind::CombineContacts { .. }
    )
}

/// What reverses a task that finished, if anything does (§11.5).
fn compensation_for(kind: &TaskKind) -> Vec<(TaskKind, TaskMode)> {
    match kind {
        TaskKind::DeleteContact { record, .. } => vec![(
            TaskKind::RestoreContact {
                record: record.clone(),
            },
            TaskMode::Background,
        )],
        TaskKind::CombineContacts { records, .. } => records
            .iter()
            .map(|r| {
                (
                    TaskKind::RestoreContact { record: r.clone() },
                    TaskMode::Background,
                )
            })
            .collect(),
        TaskKind::LinkOut {
            record,
            network,
            action:
                LinkOutAction::Unfollow
                | LinkOutAction::Unfriend
                | LinkOutAction::RemoveConnection
                | LinkOutAction::RemoveFriend,
            link,
        } => vec![(
            TaskKind::LinkOut {
                record: record.clone(),
                network: *network,
                action: LinkOutAction::Refollow,
                link: link.clone(),
            },
            TaskMode::NeedsUser,
        )],
        _ => vec![],
    }
}

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }

    fn find_mut(&mut self, id: &TaskId) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| &t.id == id)
    }

    /// True for an original task of an undone decision (not one of the undo's restores).
    fn is_undone(&self, t: &Task) -> bool {
        self.undone.contains(&t.decision) && !self.compensations.contains(&t.id)
    }

    /// The decision's `kind` tasks, other than undo restores, must all have
    /// succeeded; otherwise `waiting`, or `failed` once one of them settled
    /// without succeeding.
    fn step_hold(
        &self,
        t: &Task,
        is_step: fn(&TaskKind) -> bool,
        waiting: Hold,
        failed: Hold,
    ) -> Option<Hold> {
        let pending: Vec<&Task> = self
            .tasks
            .iter()
            .filter(|s| {
                s.decision == t.decision
                    && is_step(&s.kind)
                    && !self.compensations.contains(&s.id)
                    && !self.succeeded.contains(&s.id)
            })
            .collect();
        if pending.is_empty() {
            None
        } else if pending.iter().any(|s| s.state.is_settled()) {
            Some(failed)
        } else {
            Some(waiting)
        }
    }

    /// Why a delete or combine of contacts may not run yet, if it is held
    /// (§4, backups): its decision's backup must have succeeded, and a
    /// combine's copy deletes also wait for the combine to succeed. Undo
    /// restores and settled tasks are never held.
    pub fn hold(&self, t: &Task) -> Option<Hold> {
        if !is_guarded_kind(&t.kind) || self.compensations.contains(&t.id) || t.state.is_settled() {
            return None;
        }
        let backup = self.step_hold(
            t,
            |k| matches!(k, TaskKind::Backup { .. }),
            Hold::WaitingForBackup,
            Hold::BackupFailed,
        );
        if backup.is_some() {
            return backup;
        }
        // Fail closed: every contact this task deletes or rewrites must be
        // listed by a backup of the same decision that succeeded.
        let records: &[RecordId] = match &t.kind {
            TaskKind::DeleteContact { record, .. } => std::slice::from_ref(record),
            TaskKind::CombineContacts { records, .. } => records,
            _ => &[],
        };
        let backed_up = |r: &RecordId| {
            self.tasks.iter().any(|b| {
                b.decision == t.decision
                    && self.succeeded.contains(&b.id)
                    && matches!(&b.kind, TaskKind::Backup { records } if records.contains(r))
            })
        };
        if !records.iter().all(backed_up) {
            return Some(Hold::MissingBackup);
        }
        if matches!(
            t.kind,
            TaskKind::DeleteContact {
                combine_copy: true,
                ..
            }
        ) {
            let combined = self.tasks.iter().any(|c| {
                c.decision == t.decision
                    && matches!(c.kind, TaskKind::CombineContacts { .. })
                    && !self.compensations.contains(&c.id)
            });
            if !combined {
                return Some(Hold::MissingCombine);
            }
            return self.step_hold(
                t,
                |k| matches!(k, TaskKind::CombineContacts { .. }),
                Hold::WaitingForCombine,
                Hold::CombineFailed,
            );
        }
        None
    }

    /// Queues the restores that reverse `done` tasks of an undone decision,
    /// skipping any already queued. Returns the new tasks.
    fn queue_compensations(&mut self, decision: &DecisionId, done: &[TaskKind]) -> Vec<Task> {
        let restores: Vec<(TaskKind, TaskMode)> = done.iter().flat_map(compensation_for).collect();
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
        self.compensations
            .extend(new_tasks.iter().map(|t| t.id.clone()));
        self.tasks.extend(new_tasks.iter().cloned());
        new_tasks
    }

    /// Settles a task of an undone decision: finished work is reversed, work
    /// that would be retried is cancelled, and an unknown outcome waits for a
    /// re-check. It never goes back to Pending.
    fn settle_undone(&mut self, id: &TaskId) {
        let Some(t) = self.find_mut(id) else { return };
        let (decision, kind) = (t.decision.clone(), t.kind.clone());
        match t.state {
            TaskState::Done => {
                self.queue_compensations(&decision, &[kind]);
            }
            TaskState::Pending | TaskState::RetryAt { .. } | TaskState::Waiting(_) => {
                t.state = TaskState::Cancelled
            }
            _ => {}
        }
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
            background: ids(&|t| {
                t.mode == TaskMode::Background
                    && t.state == TaskState::Pending
                    && self.hold(t).is_none()
            }),
            user_serial: ids(&|t| {
                t.mode == TaskMode::NeedsUser
                    && matches!(t.state, TaskState::Pending | TaskState::Opened)
            }),
            recheck: ids(&|t| t.state == TaskState::RecheckAfterUndo),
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

    /// Claims a task and checks its precondition. A task of an undone decision
    /// never runs: the check only decides whether its effect happened (then
    /// the restore is queued) or not (then it is cancelled).
    pub fn claim_and_check(
        &mut self,
        id: &TaskId,
        device: &DeviceId,
        pc: &dyn PreconditionCheck,
    ) -> Result<ClaimOutcome, QueueError> {
        let idx = self
            .tasks
            .iter()
            .position(|t| &t.id == id)
            .ok_or_else(|| QueueError::UnknownTask(id.clone()))?;
        let undone = self.is_undone(&self.tasks[idx]);
        // A change the core saw wins over the app's check, and over a hold:
        // the task will never run, so it stops now.
        let changed = !undone && self.changed.contains(id);
        let held = !undone && !changed && self.hold(&self.tasks[idx]).is_some();
        let task = &mut self.tasks[idx];
        let prev = match task.state {
            TaskState::Pending | TaskState::Waiting(_) => 0,
            TaskState::RetryAt { attempt, .. } => attempt,
            TaskState::RecheckAfterUndo if undone => 0,
            _ => return Err(QueueError::NotClaimable(id.clone())),
        };
        if held {
            return Ok(ClaimOutcome::WaitingForBackup);
        }
        task.state = TaskState::Claimed {
            device: device.clone(),
        };
        let check = match pc.check(task) {
            Precondition::Ok if changed => Precondition::Changed,
            c => c,
        };
        if undone {
            if check == Precondition::AlreadyGone {
                task.state = TaskState::Done;
                let (decision, kind) = (task.decision.clone(), task.kind.clone());
                self.queue_compensations(&decision, &[kind]);
                return Ok(ClaimOutcome::AlreadyDone);
            }
            task.state = TaskState::Cancelled;
            return Ok(ClaimOutcome::Undone);
        }
        // A backup always runs: the app copies whichever of its records still
        // exist (and reports `NotFound` if none do). Marking it done here
        // would release its deletes with no copy made.
        let is_backup = matches!(task.kind, TaskKind::Backup { .. });
        let (state, outcome) = match check {
            Precondition::AlreadyGone if is_backup => (
                TaskState::Running {
                    attempt: prev.saturating_add(1),
                },
                ClaimOutcome::Run,
            ),
            Precondition::AlreadyGone => (TaskState::Done, ClaimOutcome::AlreadyDone),
            Precondition::Changed => (
                TaskState::StoppedForVerification,
                ClaimOutcome::StoppedForVerification,
            ),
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
        let t = self.find_in(id, |s| matches!(s, TaskState::Running { .. }))?;
        t.state = TaskState::Done;
        if matches!(
            t.kind,
            TaskKind::Backup { .. } | TaskKind::CombineContacts { .. }
        ) {
            self.succeeded.insert(id.clone());
        }
        self.settle_if_undone(id);
        Ok(())
    }

    fn settle_if_undone(&mut self, id: &TaskId) {
        if self
            .tasks
            .iter()
            .find(|t| &t.id == id)
            .is_some_and(|t| self.is_undone(t))
        {
            self.settle_undone(id);
        }
    }

    pub fn on_error(
        &mut self,
        id: &TaskId,
        e: TaskError,
        now: Timestamp,
        jitter: f64,
    ) -> Result<(), QueueError> {
        let undone = self
            .tasks
            .iter()
            .find(|t| &t.id == id)
            .is_some_and(|t| self.is_undone(t));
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
                _ if undone => TaskState::RecheckAfterUndo,
                _ => TaskState::Pending,
            },
            // An undone decision needs no verification: it just ends.
            TaskError::ChangedSinceDecision if undone => TaskState::Cancelled,
            TaskError::ChangedSinceDecision => TaskState::StoppedForVerification,
            TaskError::PermissionDenied => TaskState::Waiting(WaitReason::Permission),
        };
        if undone {
            self.settle_undone(id);
        }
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
    /// A task of an undone decision left running may or may not have taken
    /// effect, so it waits for its re-check (`RecheckAfterUndo`) and never runs.
    pub fn recover_after_restart(&mut self) {
        let undone: Vec<bool> = self.tasks.iter().map(|t| self.is_undone(t)).collect();
        for (t, undone) in self.tasks.iter_mut().zip(undone) {
            match t.state {
                TaskState::Running { .. } if matches!(t.kind, TaskKind::ApiReport { .. }) => {
                    t.state = TaskState::SentUnconfirmed
                }
                TaskState::Running { .. } if undone => t.state = TaskState::RecheckAfterUndo,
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
    /// finished ones. Running tasks are reported back and settled when they
    /// finish: a success is reversed, anything else never runs again.
    pub fn undo(&mut self, decision: &DecisionId, _g: &Graph) -> UndoOutcome {
        self.undone.insert(decision.clone());
        let mut done: Vec<TaskKind> = vec![];
        let mut still_running = vec![];
        for t in self.tasks.iter_mut().filter(|t| &t.decision == decision) {
            match &t.state {
                TaskState::Pending
                | TaskState::RetryAt { .. }
                | TaskState::Waiting(_)
                | TaskState::Claimed { .. }
                | TaskState::Opened => t.state = TaskState::Cancelled,
                TaskState::Running { .. } => still_running.push(t.id.clone()),
                TaskState::Done => done.push(t.kind.clone()),
                _ => {}
            }
        }
        let new_tasks = self.queue_compensations(decision, &done);
        UndoOutcome {
            new_tasks,
            still_running,
        }
    }

    /// A re-read confirmed the record is gone: its unfinished removal tasks
    /// (the same kinds `NotFound` completes) become `Done`. Returns how many.
    /// A backup of the same decision that has not run and no longer guards
    /// any delete or combine is cancelled.
    /// For an undone decision the removal did happen, so it is reversed: the
    /// task becomes `Done` and its restore is queued.
    pub fn mark_verified(&mut self, r: &RecordId) -> usize {
        let mut n = 0;
        let mut reverse: Vec<(DecisionId, TaskKind)> = vec![];
        let mut touched: BTreeSet<DecisionId> = BTreeSet::new();
        let undone: Vec<bool> = self.tasks.iter().map(|t| self.is_undone(t)).collect();
        for (t, undone) in self.tasks.iter_mut().zip(undone) {
            let removes = match &t.kind {
                TaskKind::LinkOut {
                    action: LinkOutAction::Refollow,
                    ..
                } => false,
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
            let open = open || (undone && t.state == TaskState::RecheckAfterUndo);
            if removes && open {
                t.state = TaskState::Done;
                n += 1;
                if undone {
                    reverse.push((t.decision.clone(), t.kind.clone()));
                }
                touched.insert(t.decision.clone());
            }
        }
        // A backup that has not run and no longer guards any delete or combine
        // (the contacts are already gone) is not needed.
        for d in touched {
            let guards = self.tasks.iter().any(|t| {
                t.decision == d
                    && is_guarded_kind(&t.kind)
                    && !self.compensations.contains(&t.id)
                    && is_unfinished(&t.state)
            });
            if guards {
                continue;
            }
            for t in self.tasks.iter_mut().filter(|t| {
                t.decision == d
                    && matches!(t.kind, TaskKind::Backup { .. })
                    && matches!(
                        t.state,
                        TaskState::Pending | TaskState::RetryAt { .. } | TaskState::Waiting(_)
                    )
            }) {
                t.state = TaskState::Cancelled;
            }
        }
        for (d, kind) in reverse {
            self.queue_compensations(&d, &[kind]);
        }
        n
    }

    /// A re-read saw records at their `current` version (`None`: not in
    /// this read). Every unsettled delete or combine (not an undo's
    /// restore, not of an undone decision) whose record is now at another
    /// version than its decision saw is marked: its next claim stops it
    /// (`StoppedForVerification`) even if the app's check says `Ok`.
    /// Returns how many tasks were newly marked.
    pub fn mark_changed(&mut self, current: &dyn Fn(&RecordId) -> Option<u64>) -> usize {
        let differs = |r: &RecordId, v: u64| current(r).is_some_and(|now| now != v);
        let mut newly = vec![];
        for t in &self.tasks {
            if t.state.is_settled()
                || self.compensations.contains(&t.id)
                || self.is_undone(t)
                || self.changed.contains(&t.id)
            {
                continue;
            }
            let hit = match &t.kind {
                TaskKind::DeleteContact {
                    record, version, ..
                } => differs(record, *version),
                TaskKind::CombineContacts { versions, .. } => {
                    versions.iter().any(|(r, v)| differs(r, *v))
                }
                _ => false,
            };
            if hit {
                newly.push(t.id.clone());
            }
        }
        let n = newly.len();
        self.changed.extend(newly);
        n
    }

    /// True while a restore of the record, queued by an undo, is unsettled.
    pub fn is_restoring(&self, r: &RecordId) -> bool {
        self.tasks.iter().any(|t| {
            self.compensations.contains(&t.id)
                && !t.state.is_settled()
                && matches!(&t.kind, TaskKind::RestoreContact { record } if record == r)
        })
    }

    pub fn pending_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| is_unfinished(&t.state))
            .count()
    }

    /// True while any task of the decision is still to run or settle.
    pub fn has_unfinished(&self, decision: &DecisionId) -> bool {
        self.tasks
            .iter()
            .any(|t| &t.decision == decision && is_unfinished(&t.state))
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
    /// Appends a backup of `records` that already succeeded, so the
    /// fixture's deletes and combines are released (as after a real cut).
    fn backed_up(mut q: Queue, records: &[&str]) -> Queue {
        let mut b = mk(
            99,
            TaskKind::Backup {
                records: records.iter().map(|r| rid(r)).collect(),
            },
            TaskMode::Background,
        );
        b.state = TaskState::Done;
        q.succeeded.insert(b.id.clone());
        q.tasks.push(b);
        q
    }
    /// 1 Background delete plus 3 NeedsUser link-outs, in that order.
    fn queue_with_dana_cut() -> Queue {
        backed_up(
            queue_of(vec![
                mk(
                    0,
                    TaskKind::DeleteContact {
                        record: rid("r0"),
                        combine_copy: false,
                        version: 1,
                    },
                    TaskMode::Background,
                ),
                link_out(1, Network::Instagram),
                link_out(2, Network::X),
                link_out(3, Network::LinkedIn),
            ]),
            &["r0"],
        )
    }
    fn one_delete() -> Queue {
        backed_up(
            queue_of(vec![mk(
                0,
                TaskKind::DeleteContact {
                    record: rid("r0"),
                    combine_copy: false,
                    version: 1,
                },
                TaskMode::Background,
            )]),
            &["r0"],
        )
    }
    fn one_task() -> Queue {
        backed_up(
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
                    versions: vec![(rid("r0"), 1)],
                },
                TaskMode::Background,
            )]),
            &["r0"],
        )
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
        assert_eq!(state(&q, &id), TaskState::StoppedForVerification);
    }
    #[test]
    fn changed_since_decision_error_stops_for_verification() {
        let mut q = one_delete();
        let id = first(&q);
        claim(&mut q, &id);
        q.on_error(&id, TaskError::ChangedSinceDecision, now(), 0.0)
            .unwrap();
        assert_eq!(state(&q, &id), TaskState::StoppedForVerification);
        assert!(state(&q, &id).is_settled());
    }
    /// A re-read showed the record at another version than the decision
    /// saw: the core stops the task even if the app's check says Ok.
    #[test]
    fn a_task_the_core_knows_changed_stops_even_if_the_app_says_ok() {
        let mut q = one_delete();
        let id = first(&q);
        assert_eq!(
            q.mark_changed(&|r: &RecordId| (r.0 == "r0").then_some(2)),
            1
        );
        assert_eq!(
            q.claim_and_check(&id, &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::StoppedForVerification
        );
        assert_eq!(state(&q, &id), TaskState::StoppedForVerification);
    }
    #[test]
    fn the_same_version_is_not_a_change() {
        let mut q = one_delete();
        let id = first(&q);
        assert_eq!(q.mark_changed(&|_: &RecordId| Some(1)), 0);
        assert_eq!(
            q.claim_and_check(&id, &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::Run
        );
    }
    #[test]
    fn a_changed_combine_stops_even_while_held_for_its_backup() {
        let mut q = combine_rosa();
        let ids = all_ids(&q);
        assert_eq!(
            q.mark_changed(&|r: &RecordId| (r.0 == "r1").then_some(5)),
            2
        );
        for id in &ids[1..] {
            assert_eq!(
                q.claim_and_check(id, &dev(), &Always(Precondition::Ok))
                    .unwrap(),
                ClaimOutcome::StoppedForVerification
            );
        }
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
        // The fixture's five tasks (with its backup) plus the refollow.
        assert_eq!(q.tasks().len(), 6);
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

    fn restores(q: &Queue) -> Vec<&Task> {
        q.tasks()
            .iter()
            .filter(|t| matches!(t.kind, TaskKind::RestoreContact { .. }))
            .collect()
    }
    #[test]
    fn undo_while_running_then_success_queues_the_restore() {
        let mut q = one_delete();
        let id = first(&q);
        claim(&mut q, &id);
        let out = q.undo(&dana_decision(), &g_dana());
        assert_eq!(out.still_running, vec![id.clone()]);
        assert!(restores(&q).is_empty());
        q.on_success(&id).unwrap();
        assert_eq!(state(&q, &id), TaskState::Done);
        let r = restores(&q);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].state, TaskState::Pending);
        // The restore itself runs normally.
        let rid = r[0].id.clone();
        assert!(q.start_processing(&dev()).background.contains(&rid));
        assert_eq!(
            q.claim_and_check(&rid, &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::Run
        );
    }
    #[test]
    fn undo_while_running_then_unknown_outcome_is_rechecked_never_rerun() {
        for (pc, restored) in [(Precondition::AlreadyGone, true), (Precondition::Ok, false)] {
            let mut q = one_delete();
            let id = first(&q);
            claim(&mut q, &id);
            q.undo(&dana_decision(), &g_dana());
            q.on_error(&id, TaskError::UnknownOutcome, now(), 0.0)
                .unwrap();
            assert_eq!(state(&q, &id), TaskState::RecheckAfterUndo);
            let plan = q.start_processing(&dev());
            assert!(!plan.background.contains(&id));
            assert_eq!(plan.recheck, vec![id.clone()]);
            assert!(q.due_retries(Timestamp(i64::MAX)).is_empty());
            let out = q.claim_and_check(&id, &dev(), &Always(pc)).unwrap();
            assert_ne!(out, ClaimOutcome::Run);
            assert_eq!(restores(&q).len(), usize::from(restored), "{pc:?}");
            let want = if restored {
                TaskState::Done
            } else {
                TaskState::Cancelled
            };
            assert_eq!(state(&q, &id), want);
            assert_eq!(q.pending_count(), usize::from(restored));
        }
    }
    #[test]
    fn undo_while_running_then_retryable_error_cancels() {
        let mut q = one_delete();
        let id = first(&q);
        claim(&mut q, &id);
        q.undo(&dana_decision(), &g_dana());
        q.on_error(&id, TaskError::Transient, now(), 0.0).unwrap();
        assert_eq!(state(&q, &id), TaskState::Cancelled);
        assert!(restores(&q).is_empty());
    }
    #[test]
    fn undone_task_left_running_at_restart_is_rechecked_not_run() {
        let mut q = one_delete();
        let id = first(&q);
        claim(&mut q, &id);
        q.undo(&dana_decision(), &g_dana());
        q.recover_after_restart();
        let out = q
            .claim_and_check(&id, &dev(), &Always(Precondition::Ok))
            .unwrap();
        assert_eq!(out, ClaimOutcome::Undone);
        assert_eq!(state(&q, &id), TaskState::Cancelled);
        assert!(restores(&q).is_empty());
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

    fn backup(i: usize, records: &[&str]) -> Task {
        mk(
            i,
            TaskKind::Backup {
                records: records.iter().map(|r| rid(r)).collect(),
            },
            TaskMode::Background,
        )
    }
    fn delete(i: usize, r: &str, combine_copy: bool) -> Task {
        mk(
            i,
            TaskKind::DeleteContact {
                record: rid(r),
                combine_copy,
                version: 1,
            },
            TaskMode::Background,
        )
    }
    /// What a cut of a contact queues: its backup, then the delete.
    fn backup_then_delete() -> Queue {
        queue_of(vec![backup(0, &["r0"]), delete(1, "r0", false)])
    }
    fn combine_rosa() -> Queue {
        queue_of(vec![
            backup(0, &["r0", "r1"]),
            mk(
                1,
                TaskKind::CombineContacts {
                    into: AccountRef {
                        id: "icloud".into(),
                        display: "iCloud".into(),
                        read_only: false,
                        also_in: String::new(),
                    },
                    records: vec![rid("r0"), rid("r1")],
                    versions: vec![(rid("r0"), 1), (rid("r1"), 1)],
                },
                TaskMode::Background,
            ),
            delete(2, "r1", true),
        ])
    }

    /// A delete or combine with no backup of its own decision listing its
    /// records never runs: the gate fails closed (final review item 6).
    #[test]
    fn a_delete_without_any_backup_is_held() {
        let mut q = queue_of(vec![delete(0, "r0", false)]);
        let id = first(&q);
        assert_eq!(q.hold(&q.tasks[0]), Some(Hold::MissingBackup));
        assert!(q.start_processing(&dev()).background.is_empty());
        assert_eq!(
            q.claim_and_check(&id, &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
        assert_eq!(state(&q, &id), TaskState::Pending);
    }
    #[test]
    fn a_combine_without_any_backup_is_held() {
        let mut q = combine_rosa();
        q.tasks.remove(0);
        assert_eq!(q.hold(&q.tasks[0]), Some(Hold::MissingBackup));
        assert_eq!(q.hold(&q.tasks[1]), Some(Hold::MissingBackup));
    }
    #[test]
    fn a_backup_that_does_not_list_the_record_does_not_release_it() {
        let mut q = queue_of(vec![backup(0, &["r9"]), delete(1, "r0", false)]);
        let ids = all_ids(&q);
        succeed(&mut q, &ids[0]);
        assert_eq!(q.hold(&q.tasks[1]), Some(Hold::MissingBackup));
        assert!(q.start_processing(&dev()).background.is_empty());
    }
    #[test]
    fn a_copy_delete_without_a_combine_is_held() {
        let mut q = queue_of(vec![backup(0, &["r0", "r1"]), delete(1, "r1", true)]);
        let ids = all_ids(&q);
        succeed(&mut q, &ids[0]);
        assert_eq!(q.hold(&q.tasks[1]), Some(Hold::MissingCombine));
        assert_eq!(
            q.claim_and_check(&ids[1], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
    }
    #[test]
    fn delete_waits_for_its_backup() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        let plan = q.start_processing(&dev());
        assert_eq!(plan.background, vec![ids[0].clone()]);
        let out = q
            .claim_and_check(&ids[1], &dev(), &Always(Precondition::Ok))
            .unwrap();
        assert_eq!(out, ClaimOutcome::WaitingForBackup);
        assert_eq!(state(&q, &ids[1]), TaskState::Pending);
        // The backup running is not enough: it must be done.
        claim(&mut q, &ids[0]);
        assert!(!q.start_processing(&dev()).background.contains(&ids[1]));
        assert_eq!(
            q.claim_and_check(&ids[1], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
        q.on_success(&ids[0]).unwrap();
        let plan = q.start_processing(&dev());
        assert_eq!(plan.background, vec![ids[1].clone()]);
        assert_eq!(
            q.claim_and_check(&ids[1], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::Run
        );
    }
    #[test]
    fn combine_waits_for_its_backup() {
        // Backup, then the combine, then the copy deletes.
        let mut q = combine_rosa();
        let ids = all_ids(&q);
        let plan = q.start_processing(&dev());
        assert_eq!(plan.background, vec![ids[0].clone()]);
        for id in &ids[1..] {
            assert_eq!(
                q.claim_and_check(id, &dev(), &Always(Precondition::Ok))
                    .unwrap(),
                ClaimOutcome::WaitingForBackup
            );
            assert_eq!(state(&q, id), TaskState::Pending);
        }
        assert_eq!(q.hold(&q.tasks[1]), Some(Hold::WaitingForBackup));
        assert_eq!(q.hold(&q.tasks[2]), Some(Hold::WaitingForBackup));
        succeed(&mut q, &ids[0]);
        let plan = q.start_processing(&dev());
        assert_eq!(plan.background, vec![ids[1].clone()]);
        assert_eq!(q.hold(&q.tasks[1]), None);
        assert_eq!(q.hold(&q.tasks[2]), Some(Hold::WaitingForCombine));
        assert_eq!(
            q.claim_and_check(&ids[2], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
        assert_eq!(state(&q, &ids[2]), TaskState::Pending);
        // The combine running is not enough either.
        claim(&mut q, &ids[1]);
        assert!(q.start_processing(&dev()).background.is_empty());
        q.on_success(&ids[1]).unwrap();
        let plan = q.start_processing(&dev());
        assert_eq!(plan.background, vec![ids[2].clone()]);
        assert_eq!(q.hold(&q.tasks[2]), None);
    }
    #[test]
    fn failed_combine_never_lets_its_copy_deletes_run() {
        let mut q = combine_rosa();
        let ids = all_ids(&q);
        succeed(&mut q, &ids[0]);
        claim(&mut q, &ids[1]);
        q.on_error(&ids[1], TaskError::Forbidden(Network::Facebook), now(), 0.0)
            .unwrap();
        assert!(!q.start_processing(&dev()).background.contains(&ids[2]));
        assert_eq!(q.hold(&q.tasks[2]), Some(Hold::CombineFailed));
    }
    #[test]
    fn backup_reported_gone_still_runs_for_the_records_left() {
        let mut q = queue_of(vec![
            backup(0, &["r0", "r1"]),
            delete(1, "r0", false),
            delete(2, "r1", false),
        ]);
        let ids = all_ids(&q);
        q.start_processing(&dev());
        assert_eq!(
            q.claim_and_check(&ids[0], &dev(), &Always(Precondition::AlreadyGone))
                .unwrap(),
            ClaimOutcome::Run
        );
        assert_eq!(state(&q, &ids[0]), TaskState::Running { attempt: 1 });
        assert_eq!(
            q.claim_and_check(&ids[2], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
        assert!(!q.start_processing(&dev()).background.contains(&ids[2]));
        q.on_success(&ids[0]).unwrap();
        let plan = q.start_processing(&dev());
        assert_eq!(plan.background, vec![ids[1].clone(), ids[2].clone()]);
    }
    #[test]
    fn single_record_backup_reported_gone_does_not_release_its_delete() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        q.start_processing(&dev());
        assert_eq!(
            q.claim_and_check(&ids[0], &dev(), &Always(Precondition::AlreadyGone))
                .unwrap(),
            ClaimOutcome::Run
        );
        assert_eq!(
            q.claim_and_check(&ids[1], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
        // Nothing left to copy: the app reports NotFound.
        q.on_error(&ids[0], TaskError::NotFound, now(), 0.0)
            .unwrap();
        assert!(matches!(
            state(&q, &ids[0]),
            TaskState::CouldntFinish { .. }
        ));
        assert_eq!(q.hold(&q.tasks[1]), Some(Hold::BackupFailed));
        assert_eq!(
            q.claim_and_check(&ids[1], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
        assert_eq!(state(&q, &ids[1]), TaskState::Pending);
    }
    #[test]
    fn only_a_backup_that_succeeded_opens_the_gate() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        // Done by any other path (here set directly) is not a backup made.
        q.tasks[0].state = TaskState::Done;
        assert!(!q.start_processing(&dev()).background.contains(&ids[1]));
        assert_eq!(
            q.claim_and_check(&ids[1], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
        assert_eq!(q.hold(&q.tasks[1]), Some(Hold::BackupFailed));
    }
    #[test]
    fn a_succeeded_backup_survives_a_snapshot_round_trip() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        succeed(&mut q, &ids[0]);
        let q2: Queue = serde_json::from_slice(&serde_json::to_vec(&q).unwrap()).unwrap();
        let mut q2 = q2;
        assert_eq!(q2.start_processing(&dev()).background, vec![ids[1].clone()]);
        // A snapshot written before the field existed reads as "nothing succeeded".
        let mut v = serde_json::to_value(&q).unwrap();
        v.as_object_mut().unwrap().remove("succeeded");
        let mut q3: Queue = serde_json::from_value(v).unwrap();
        assert!(!q3.start_processing(&dev()).background.contains(&ids[1]));
    }
    #[test]
    fn held_tasks_report_why() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        assert_eq!(q.hold(&q.tasks[0]), None);
        assert_eq!(q.hold(&q.tasks[1]), Some(Hold::WaitingForBackup));
        claim(&mut q, &ids[0]);
        q.on_error(&ids[0], TaskError::PermissionDenied, now(), 0.0)
            .unwrap();
        assert_eq!(q.hold(&q.tasks[1]), Some(Hold::WaitingForBackup));
        claim(&mut q, &ids[0]);
        q.on_error(&ids[0], TaskError::Forbidden(Network::Facebook), now(), 0.0)
            .unwrap();
        assert_eq!(q.hold(&q.tasks[1]), Some(Hold::BackupFailed));
        // Undo settles the held delete: nothing is held any more.
        q.undo(&dana_decision(), &g_dana());
        assert_eq!(q.hold(&q.tasks[1]), None);
    }
    #[test]
    fn failed_backup_never_lets_the_delete_run() {
        type Fail<'a> = &'a dyn Fn(&mut Queue, &TaskId);
        let fails: [Fail; 3] = [
            &|q, id| {
                claim(q, id);
                q.on_error(id, TaskError::Forbidden(Network::Facebook), now(), 0.0)
                    .unwrap();
            },
            &|q, id| {
                claim(q, id);
                q.on_error(id, TaskError::PermissionDenied, now(), 0.0)
                    .unwrap();
            },
            &|q, id| {
                q.claim_and_check(id, &dev(), &Always(Precondition::Changed))
                    .unwrap();
            },
        ];
        for fail in fails {
            let mut q = backup_then_delete();
            let ids = all_ids(&q);
            q.start_processing(&dev());
            fail(&mut q, &ids[0]);
            assert_ne!(state(&q, &ids[0]), TaskState::Done);
            let plan = q.start_processing(&dev());
            assert!(!plan.background.contains(&ids[1]));
            assert!(!plan.recheck.contains(&ids[1]));
            assert_eq!(
                q.claim_and_check(&ids[1], &dev(), &Always(Precondition::Ok))
                    .unwrap(),
                ClaimOutcome::WaitingForBackup
            );
            assert_eq!(state(&q, &ids[1]), TaskState::Pending);
            assert!(!q.due_retries(Timestamp(i64::MAX)).contains(&ids[1]));
        }
    }
    #[test]
    fn undo_before_the_backup_ran_cancels_both() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        let out = q.undo(&dana_decision(), &g_dana());
        assert!(out.new_tasks.is_empty());
        assert_eq!(state(&q, &ids[0]), TaskState::Cancelled);
        assert_eq!(state(&q, &ids[1]), TaskState::Cancelled);
        assert_eq!(q.pending_count(), 0);
    }
    #[test]
    fn undo_after_the_delete_ran_restores_from_the_backup() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        succeed(&mut q, &ids[0]);
        succeed(&mut q, &ids[1]);
        let out = q.undo(&dana_decision(), &g_dana());
        assert_eq!(out.new_tasks.len(), 1);
        let rid0 = out.new_tasks[0].id.clone();
        assert!(matches!(
            out.new_tasks[0].kind,
            TaskKind::RestoreContact { .. }
        ));
        // The restore is the undo's own work: it is not held behind any backup.
        assert!(q.start_processing(&dev()).background.contains(&rid0));
        assert_eq!(
            q.claim_and_check(&rid0, &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::Run
        );
    }
    #[test]
    fn undo_while_delete_runs_after_backup_keeps_working() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        succeed(&mut q, &ids[0]);
        claim(&mut q, &ids[1]);
        let out = q.undo(&dana_decision(), &g_dana());
        assert_eq!(out.still_running, vec![ids[1].clone()]);
        q.on_error(&ids[1], TaskError::UnknownOutcome, now(), 0.0)
            .unwrap();
        assert_eq!(state(&q, &ids[1]), TaskState::RecheckAfterUndo);
        assert_eq!(q.start_processing(&dev()).recheck, vec![ids[1].clone()]);
        assert_eq!(
            q.claim_and_check(&ids[1], &dev(), &Always(Precondition::AlreadyGone))
                .unwrap(),
            ClaimOutcome::AlreadyDone
        );
        assert_eq!(restores(&q).len(), 1);
    }
    #[test]
    fn gated_delete_survives_a_restart_still_gated() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        claim(&mut q, &ids[0]);
        q.recover_after_restart();
        let bytes = serde_json::to_vec(&q).unwrap();
        let mut q: Queue = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(q.start_processing(&dev()).background, vec![] as Vec<TaskId>);
        assert_eq!(q.due_retries(Timestamp(i64::MAX)), vec![ids[0].clone()]);
        assert_eq!(
            q.claim_and_check(&ids[1], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
    }

    #[test]
    fn verified_removal_settles_a_backup_left_with_nothing_to_protect() {
        let mut q = backup_then_delete();
        let ids = all_ids(&q);
        assert_eq!(q.mark_verified(&rid("r0")), 1);
        assert_eq!(state(&q, &ids[1]), TaskState::Done);
        // The contact is already gone: there is nothing left to back up for.
        assert_eq!(state(&q, &ids[0]), TaskState::Cancelled);
        assert_eq!(q.pending_count(), 0);
    }
    #[test]
    fn verified_removal_keeps_the_backup_while_another_delete_needs_it() {
        let mut q = queue_of(vec![
            backup(0, &["r0", "r1"]),
            delete(1, "r0", false),
            delete(2, "r1", false),
        ]);
        let ids = all_ids(&q);
        q.mark_verified(&rid("r0"));
        assert_eq!(state(&q, &ids[0]), TaskState::Pending);
        assert_eq!(
            q.claim_and_check(&ids[2], &dev(), &Always(Precondition::Ok))
                .unwrap(),
            ClaimOutcome::WaitingForBackup
        );
        // A combine still to run keeps it too.
        let mut q = combine_rosa();
        let ids = all_ids(&q);
        q.mark_verified(&rid("r1"));
        assert_eq!(state(&q, &ids[2]), TaskState::Done);
        assert_eq!(state(&q, &ids[0]), TaskState::Pending);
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

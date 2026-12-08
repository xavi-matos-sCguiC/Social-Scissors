"""The task queue over the generated bindings. Run via run_python.sh."""

import unittest

from scissors_ffi import (
    ClaimView,
    FfiError,
    PreconditionView,
    TaskErrorInput,
    TaskKindView,
)

from test_deck import ACCOUNT, NOW, contact, cut, seeded, titled, answer
from test_session import MemoryLog, MemorySnapshots, open_session
from scissors_ffi import StoreFailure
from scissors_ffi import FrequencyView, ReadScopeView, contact_version


def cut_first(session, log=None):
    card = titled(session.next_batch(NOW), "Given0 Family0")
    session.decide(card.handle, answer(FrequencyView.RARELY), NOW)
    assert session.decide(card.handle, cut(), NOW).is_recorded()
    return card


def backed_up_delete(session):
    """Runs the cut's backup to success (a delete never runs before it) and
    returns the delete, now offered by the plan."""
    backup = next(t for t in session.tasks() if t.kind.is_backup())
    delete = next(t for t in session.tasks() if t.kind.is_delete_contact())
    session.start_processing()
    assert session.claim(backup.id, PreconditionView.OK) == ClaimView.RUN
    session.task_succeeded(backup.id)
    assert delete.id in session.start_processing().background
    return delete


def state_of(session, task_id):
    return next(t for t in session.tasks() if t.id == task_id).state


class QueueTests(unittest.TestCase):
    def test_cut_contact_runs_backup_then_delete(self):
        session = seeded(1)
        cut_first(session)
        # The frequency answer queued a SaveAnswer task; the cut, a backup
        # of the contact and its delete.
        tasks = session.tasks()
        self.assertEqual(session.pending_count(), 3)
        save = next(t for t in tasks if t.kind.is_other())
        self.assertEqual(save.kind.label, "Save how often you contact them")
        self.assertEqual(save.label, save.kind.label)
        backup = next(t for t in tasks if t.kind.is_backup())
        self.assertEqual(backup.kind.record_ids, ["contacts:id-0"])
        self.assertEqual(backup.label, "Back up 1 original")
        self.assertFalse(backup.needs_user)
        delete = next(t for t in tasks if t.kind.is_delete_contact())
        self.assertEqual(delete.label, "Delete from Contacts")
        self.assertEqual(delete.kind.record_id, "contacts:id-0")
        self.assertFalse(delete.kind.combine_copy)
        self.assertFalse(delete.needs_user)
        self.assertEqual(delete.state, "pending")
        self.assertIsNone(delete.detail)
        self.assertEqual(delete.wait_reason, "waiting_for_backup")

        # The delete is not offered until its backup is done.
        plan = session.start_processing()
        self.assertEqual(set(plan.background), {save.id, backup.id})
        self.assertEqual(plan.user_steps, [])
        self.assertEqual(plan.recheck, [])
        self.assertEqual(
            session.claim(delete.id, PreconditionView.OK),
            ClaimView.WAITING_FOR_BACKUP,
        )
        self.assertEqual(state_of(session, delete.id), "pending")

        self.assertEqual(session.claim(backup.id, PreconditionView.OK), ClaimView.RUN)
        self.assertNotIn(delete.id, session.start_processing().background)
        session.task_succeeded(backup.id)
        self.assertEqual(state_of(session, backup.id), "done")
        released = next(t for t in session.tasks() if t.id == delete.id)
        self.assertIsNone(released.wait_reason)

        plan = session.start_processing()
        self.assertEqual(set(plan.background), {save.id, delete.id})
        self.assertEqual(session.claim(delete.id, PreconditionView.OK), ClaimView.RUN)
        self.assertEqual(state_of(session, delete.id), "running")
        session.task_succeeded(delete.id)
        self.assertEqual(state_of(session, delete.id), "done")
        self.assertEqual(session.pending_count(), 1)
        self.assertEqual(session.claim(save.id, PreconditionView.OK), ClaimView.RUN)
        session.task_succeeded(save.id)
        self.assertEqual(session.pending_count(), 0)

    def test_failed_backup_keeps_the_delete_from_running(self):
        session = seeded(1)
        cut_first(session)
        backup = next(t for t in session.tasks() if t.kind.is_backup())
        delete = next(t for t in session.tasks() if t.kind.is_delete_contact())
        session.start_processing()
        session.claim(backup.id, PreconditionView.OK)
        session.task_failed(backup.id, TaskErrorInput.PERMISSION_DENIED(), NOW)
        waiting = next(t for t in session.tasks() if t.id == backup.id)
        self.assertEqual(waiting.state, "waiting")
        self.assertEqual(waiting.wait_reason, "permission")
        self.assertNotIn(delete.id, session.start_processing().background)
        self.assertEqual(
            session.claim(delete.id, PreconditionView.OK),
            ClaimView.WAITING_FOR_BACKUP,
        )
        self.assertEqual(state_of(session, delete.id), "pending")

    def test_held_delete_says_why(self):
        session = seeded(1)
        cut_first(session)
        backup = next(t for t in session.tasks() if t.kind.is_backup())
        delete = next(t for t in session.tasks() if t.kind.is_delete_contact())
        self.assertEqual(delete.state, "pending")
        self.assertEqual(delete.wait_reason, "waiting_for_backup")
        self.assertIsNone(backup.wait_reason)
        session.start_processing()
        # A contact reported gone is still backed up (whatever is left).
        self.assertEqual(
            session.claim(backup.id, PreconditionView.ALREADY_GONE), ClaimView.RUN
        )
        self.assertEqual(
            session.claim(delete.id, PreconditionView.OK),
            ClaimView.WAITING_FOR_BACKUP,
        )
        # Nothing was left to copy: the backup failed, the delete never runs.
        session.task_failed(backup.id, TaskErrorInput.NOT_FOUND(), NOW)
        self.assertEqual(state_of(session, backup.id), "couldnt_finish")
        held = next(t for t in session.tasks() if t.id == delete.id)
        self.assertEqual(held.state, "pending")
        self.assertEqual(held.wait_reason, "backup_failed")
        self.assertNotIn(delete.id, session.start_processing().background)
        self.assertEqual(
            session.claim(delete.id, PreconditionView.OK),
            ClaimView.WAITING_FOR_BACKUP,
        )

    def test_undo_while_running_queues_restore(self):
        session = seeded(1)
        cut_first(session)
        delete = backed_up_delete(session)
        self.assertEqual(session.claim(delete.id, PreconditionView.OK), ClaimView.RUN)
        session.undo_last(NOW)
        session.task_succeeded(delete.id)
        restores = [t for t in session.tasks() if t.kind.is_restore_contact()]
        self.assertEqual(len(restores), 1)
        self.assertEqual(restores[0].kind.record_id, "contacts:id-0")
        self.assertEqual(restores[0].state, "pending")
        self.assertEqual(restores[0].label, "Restore to Contacts from backup")

    def test_unknown_task_id_is_a_typed_error(self):
        session = seeded(1)
        with self.assertRaises(FfiError.UnknownTask):
            session.claim("nope", PreconditionView.OK)
        with self.assertRaises(FfiError.UnknownTask):
            session.task_succeeded("nope")
        with self.assertRaises(FfiError.UnknownTask):
            session.task_failed("nope", TaskErrorInput.OFFLINE(), NOW)
        with self.assertRaises(FfiError.UnknownTask):
            session.mark_done("nope")

    def test_wrong_state_is_a_typed_error(self):
        session = seeded(1)
        cut_first(session)
        first = next(t for t in session.tasks() if t.kind.is_delete_contact())
        with self.assertRaises(FfiError.WrongTaskState):
            session.task_succeeded(first.id)  # not running
        backed_up_delete(session)
        session.claim(first.id, PreconditionView.OK)
        with self.assertRaises(FfiError.WrongTaskState):
            session.claim(first.id, PreconditionView.OK)  # already running

    def test_precondition_changed_stops_for_verification(self):
        session = seeded(1)
        cut_first(session)
        delete = backed_up_delete(session)
        self.assertEqual(
            session.claim(delete.id, PreconditionView.CHANGED),
            ClaimView.STOPPED_FOR_VERIFICATION,
        )
        stopped = next(t for t in session.tasks() if t.id == delete.id)
        self.assertEqual(stopped.state, "stopped_for_verification")
        self.assertEqual(stopped.detail, "changed_since_decision")

    def test_delete_carries_the_version_contact_version_computes(self):
        session = seeded(1)
        cut_first(session)
        delete = next(t for t in session.tasks() if t.kind.is_delete_contact())
        self.assertEqual(delete.kind.version, contact_version(contact(0)))
        edited = contact(0)
        edited.phones = ["+15550009999"]
        self.assertNotEqual(delete.kind.version, contact_version(edited))

    def test_edit_after_the_cut_stops_the_delete_even_if_the_app_says_ok(self):
        session = seeded(1)
        cut_first(session)
        edited = contact(0)
        edited.phones = ["+15550009999"]
        summary = session.reconcile_contacts(
            ACCOUNT, [edited], ReadScopeView.FULL, NOW
        )
        self.assertEqual(summary.updated, 1)
        delete = next(t for t in session.tasks() if t.kind.is_delete_contact())
        self.assertEqual(
            session.claim(delete.id, PreconditionView.OK),
            ClaimView.STOPPED_FOR_VERIFICATION,
        )
        self.assertEqual(state_of(session, delete.id), "stopped_for_verification")

    def test_snapshot_failure_after_a_change_is_not_saved(self):
        class Flaky(MemorySnapshots):
            fail = False

            def write_atomic(self, data):
                if self.fail:
                    raise StoreFailure.Io(message="disk full")
                super().write_atomic(data)

        log, snapshots = MemoryLog(), Flaky()
        session = seeded(1, log, snapshots)
        card = titled(session.next_batch(NOW), "Given0 Family0")
        before = snapshots.data
        snapshots.fail = True
        # The answer is logged and applied; only the snapshot is missing.
        with self.assertRaises(FfiError.NotSaved) as caught:
            session.decide(card.handle, answer(FrequencyView.RARELY), NOW)
        self.assertIn("disk full", caught.exception.message)
        self.assertEqual(len(log.entries), 1)
        with self.assertRaises(FfiError.NotSaved):
            session.decide(card.handle, cut(), NOW)
        self.assertEqual(len(log.entries), 2)
        backup = next(t for t in session.tasks() if t.kind.is_backup())
        with self.assertRaises(FfiError.NotSaved):
            session.claim(backup.id, PreconditionView.OK)
        self.assertEqual(state_of(session, backup.id), "running")
        with self.assertRaises(FfiError.NotSaved):
            session.task_succeeded(backup.id)
        self.assertEqual(state_of(session, backup.id), "done")
        # Nothing was recorded by a plain save: that stays a store error.
        with self.assertRaises(FfiError.Store):
            session.save()
        # Relaunch on the last snapshot that was written: the log brings
        # both decisions back.
        snapshots.fail = False
        snapshots.data = before
        reopened = open_session(log, snapshots)
        self.assertEqual(reopened.replay_report().applied, 2)
        self.assertTrue(any(t.kind.is_delete_contact() for t in reopened.tasks()))

    def test_failure_retries_and_due_retries(self):
        session = seeded(1)
        cut_first(session)
        delete = backed_up_delete(session)
        session.claim(delete.id, PreconditionView.OK)
        session.task_failed(delete.id, TaskErrorInput.TRANSIENT(), NOW)
        self.assertEqual(state_of(session, delete.id), "retry_at")
        self.assertEqual(session.due_retries(NOW), [])
        self.assertEqual(session.due_retries(NOW + 10_000), [delete.id])
        self.assertEqual(
            session.claim(delete.id, PreconditionView.OK), ClaimView.RUN
        )

    def test_forbidden_couldnt_finish_has_detail(self):
        session = seeded(1)
        cut_first(session)
        delete = backed_up_delete(session)
        session.claim(delete.id, PreconditionView.OK)
        session.task_failed(delete.id, TaskErrorInput.FORBIDDEN(network="mastodon"), NOW)
        t = next(t for t in session.tasks() if t.id == delete.id)
        self.assertEqual(t.state, "couldnt_finish")
        self.assertEqual(t.detail, "Mastodon no longer allows this")

    def test_unknown_network_is_an_invalid_decision(self):
        session = seeded(1)
        cut_first(session)
        delete = backed_up_delete(session)
        session.claim(delete.id, PreconditionView.OK)
        with self.assertRaises(FfiError.InvalidDecision):
            session.task_failed(
                delete.id, TaskErrorInput.AUTH_EXPIRED(network="myspace"), NOW
            )

    def test_every_queue_mutation_writes_the_snapshot(self):
        snapshots = MemorySnapshots()
        session = seeded(1, snapshots=snapshots)
        cut_first(session)
        first = backed_up_delete(session)
        steps = [
            session.start_processing,
            lambda: session.claim(first.id, PreconditionView.OK),
            lambda: session.task_failed(first.id, TaskErrorInput.OFFLINE(), NOW),
        ]
        for step in steps:
            before = snapshots.writes
            step()
            self.assertEqual(snapshots.writes, before + 1)

    def test_restart_mid_task_recovers_through_reopen(self):
        log, snapshots = MemoryLog(), MemorySnapshots()
        session = seeded(1, log, snapshots)
        cut_first(session)
        delete = backed_up_delete(session)
        session.claim(delete.id, PreconditionView.OK)  # running, then the app dies
        reopened = open_session(log, snapshots)
        self.assertEqual(state_of(reopened, delete.id), "retry_at")
        # The report-never-resent case needs an ApiReport task, which needs
        # network records the FFI can't take in yet: see the Rust test
        # `restart_mid_report_is_never_resent` in ffi/src/views.rs.


if __name__ == "__main__":
    unittest.main()

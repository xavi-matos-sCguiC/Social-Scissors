"""The deck over the generated bindings. Run via run_python.sh."""

import unittest

from scissors_ffi import (
    ActionInput,
    CardKindView,
    ChannelView,
    FfiError,
    FrequencyView,
    GuardAnimation,
    ReadScopeView,
)

from test_contacts import ACCOUNT, contact
from test_session import MemoryLog, MemorySnapshots, open_session

NOW = 1_800_000_000


def seeded(n, log=None, snapshots=None):
    session = open_session(log, snapshots)
    session.reconcile_contacts(
        ACCOUNT, [contact(i) for i in range(n)], ReadScopeView.FULL, NOW
    )
    return session


def answer(frequency):
    return ActionInput.ANSWER(frequency=frequency, channels=[ChannelView.CALLS])


def keep():
    return ActionInput.KEEP(confirmed=False)


def cut():
    return ActionInput.CUT(confirmed=False, report=False, already_removed_on=None)


def titled(cards, title):
    return next(c for c in cards if c.title == title)


class DeckTests(unittest.TestCase):
    def test_batch_has_ten_cards_with_labels(self):
        session = seeded(40)
        cards = session.next_batch(NOW)
        self.assertEqual(len(cards), 10)
        self.assertEqual(len({c.handle for c in cards}), 10)
        for c in cards:
            self.assertEqual(c.kind, CardKindView.UNCLEAR)
            self.assertTrue(c.needs_answer)
            self.assertFalse(c.returning)
            self.assertIsNone(c.verification)
            self.assertRegex(c.title, r"^Given\d+ Family\d+$")
            self.assertEqual(
                (c.labels.left, c.labels.right, c.labels.up, c.labels.down),
                ("Cut", "Keep", "Later", "Check in Contacts"),
            )
            self.assertEqual(c.labels.down_sub, "opens Contacts, then resolve later")
            self.assertIsNone(c.labels.review_one_by_one)
            [person] = c.people
            self.assertEqual(person.source_label, "Contacts · iCloud")
            self.assertEqual(person.account_id, "icloud")
            self.assertEqual(person.display_name, c.title)
            self.assertEqual(len(person.phones), 1)

    def test_cut_on_familiar_returns_guard_with_shake(self):
        session = seeded(3)
        card = titled(session.next_batch(NOW), "Given0 Family0")
        self.assertTrue(session.decide(card.handle, cut(), NOW).is_needs_answer_first())
        recorded = session.decide(card.handle, answer(FrequencyView.THIS_WEEK), NOW)
        self.assertTrue(recorded.is_recorded())
        result = session.decide(card.handle, cut(), NOW)
        self.assertTrue(result.is_needs_confirmation())
        guard = result.guard_view
        self.assertEqual(guard.animation, GuardAnimation.SHAKE)
        self.assertEqual(guard.title, "Cut Given0 Family0?")
        self.assertEqual(guard.confirm, "Yes, cut Given0")
        self.assertEqual(guard.mistake, "My mistake, don't cut")
        # The familiar card now says why.
        again = titled(session.next_batch(NOW), "Given0 Family0")
        self.assertEqual(again.kind, CardKindView.FRESH)
        self.assertEqual(again.evidence, ["You said you contact them this week"])
        confirmed = ActionInput.CUT(confirmed=True, report=False, already_removed_on=None)
        self.assertTrue(session.decide(card.handle, confirmed, NOW).is_recorded())

    def test_second_mistake_suggests_a_calm_break(self):
        session = seeded(3)
        cards = session.next_batch(NOW)
        self.assertIsNone(session.mistake(), "no guard shown yet")
        breaks = []
        for title in ("Given0 Family0", "Given1 Family1"):
            card = titled(cards, title)
            session.decide(card.handle, answer(FrequencyView.THIS_WEEK), NOW)
            self.assertTrue(session.decide(card.handle, cut(), NOW).is_needs_confirmation())
            breaks.append(session.mistake())
        self.assertIsNone(breaks[0])
        self.assertEqual(breaks[1].title, "Time for a short break?")
        self.assertFalse(breaks[1].playful)
        # The guard was answered: a second tap counts nothing.
        self.assertIsNone(session.mistake())

    def test_keep_going_resets_the_mistake_count(self):
        session = seeded(3)
        cards = session.next_batch(NOW)
        for title in ("Given0 Family0", "Given1 Family1"):
            card = titled(cards, title)
            session.decide(card.handle, answer(FrequencyView.THIS_WEEK), NOW)
            session.decide(card.handle, cut(), NOW)
            self.assertIsNone(session.mistake())
            session.keep_going()

    def test_stale_handle_is_unknown_card(self):
        session = seeded(3)
        card = titled(session.next_batch(NOW), "Given0 Family0")
        session.reconcile_contacts(
            ACCOUNT, [contact(1), contact(2)], ReadScopeView.FULL, NOW + 60
        )
        with self.assertRaises(FfiError.UnknownCard):
            session.decide(card.handle, keep(), NOW + 60)
        # The person now shows on a verification card instead.
        cards = session.next_batch(NOW + 60)
        gone = titled(cards, "Given0 Family0")
        self.assertEqual(gone.kind, CardKindView.VERIFICATION)
        self.assertEqual(gone.verification, "disappeared")
        self.assertNotEqual(gone.handle, card.handle)
        self.assertEqual((gone.labels.left, gone.labels.right), ("Let go", "Restore"))

    def test_garbage_handle_is_unknown_card(self):
        session = seeded(1)
        with self.assertRaises(FfiError.UnknownCard):
            session.decide("not a handle", keep(), NOW)

    def test_unknown_network_is_an_invalid_decision(self):
        session = seeded(1)
        [card] = session.next_batch(NOW)
        bad = ActionInput.CUT(confirmed=True, report=False, already_removed_on="myspace")
        with self.assertRaises(FfiError.InvalidDecision):
            session.decide(card.handle, bad, NOW)

    def test_decide_then_reopen_keeps_the_decision(self):
        log, snapshots = MemoryLog(), MemorySnapshots()
        session = seeded(3, log, snapshots)
        card = titled(session.next_batch(NOW), "Given0 Family0")
        session.decide(card.handle, answer(FrequencyView.RARELY), NOW)
        self.assertTrue(session.decide(card.handle, keep(), NOW).is_recorded())
        reopened = open_session(log, snapshots)
        handles = {c.handle for c in reopened.next_batch(NOW)}
        self.assertEqual(len(handles), 2)
        self.assertNotIn(card.handle, handles)

    def test_log_failure_surfaces_as_store_error(self):
        log = MemoryLog()
        session = seeded(3, log)
        card = titled(session.next_batch(NOW), "Given0 Family0")
        entries = len(log.entries)
        log.fail_append = True
        with self.assertRaises(FfiError.Store) as caught:
            session.decide(card.handle, answer(FrequencyView.THIS_WEEK), NOW)
        self.assertIn("disk full", caught.exception.message)
        log.fail_append = False
        self.assertEqual(len(log.entries), entries)
        # Nothing was applied: the card still asks its question.
        again = titled(session.next_batch(NOW), "Given0 Family0")
        self.assertTrue(again.needs_answer)

    def test_undo_brings_the_card_back(self):
        session = seeded(1)
        [card] = session.next_batch(NOW)
        session.decide(card.handle, answer(FrequencyView.RARELY), NOW)
        session.decide(card.handle, keep(), NOW)
        self.assertEqual(session.next_batch(NOW), [])
        session.undo_last(NOW)
        [back] = session.next_batch(NOW)
        self.assertEqual(back.handle, card.handle)
        session.undo_last(NOW)  # the answer
        [back] = session.next_batch(NOW)
        self.assertTrue(back.needs_answer)
        with self.assertRaises(FfiError.NothingToUndo):
            session.undo_last(NOW)

    def test_later_returns_the_card_marked(self):
        session = seeded(1)
        [card] = session.next_batch(NOW)
        session.decide(card.handle, ActionInput.LATER(), NOW)
        [back] = session.next_batch(NOW)
        self.assertTrue(back.returning)

    def test_every_mutation_writes_the_snapshot(self):
        snapshots = MemorySnapshots()
        session = seeded(3, snapshots=snapshots)
        cards = session.next_batch(NOW)
        card = titled(cards, "Given0 Family0")
        steps = [
            lambda: session.decide(card.handle, answer(FrequencyView.THIS_WEEK), NOW),
            lambda: session.decide(card.handle, cut(), NOW),
            session.mistake,
            session.keep_going,
            lambda: session.undo_last(NOW),
            lambda: session.next_batch(NOW),
        ]
        for step in steps:
            before = snapshots.writes
            step()
            self.assertEqual(snapshots.writes, before + 1, step)


if __name__ == "__main__":
    unittest.main()

"""Contacts reconcile over the generated bindings. Run via run_python.sh."""

import unittest

from scissors_ffi import AccountInput, ContactInput, ReadScopeView

from test_session import MemoryLog, MemorySnapshots, open_session

ACCOUNT = AccountInput(id="icloud", display="iCloud", read_only=False)


def contact(n, linked=()):
    return ContactInput(
        identifier=f"id-{n}",
        given_name=f"Given{n}",
        family_name=f"Family{n}",
        organization="",
        nickname="",
        phones=[f"+1555{n:07d}"],
        emails=[],
        thumbnail_sha256_prefix=None,
        linked_identifiers=list(linked),
    )


class ContactsTests(unittest.TestCase):
    def test_first_read_adds_and_writes_the_snapshot(self):
        snapshots = MemorySnapshots()
        session = open_session(snapshots=snapshots)
        writes = snapshots.writes
        summary = session.reconcile_contacts(
            ACCOUNT, [contact(1), contact(2)], ReadScopeView.FULL, 1000
        )
        self.assertEqual(summary.added, 2)
        self.assertEqual(summary.new_cards, 0)
        self.assertEqual(snapshots.writes, writes + 1)

    def test_limited_read_never_floods_disappearances(self):
        session = open_session()
        everyone = [contact(n) for n in range(30)]
        session.reconcile_contacts(ACCOUNT, everyone, ReadScopeView.FULL, 1000)
        summary = session.reconcile_contacts(
            ACCOUNT, everyone[:5], ReadScopeView.LIMITED, 2000
        )
        self.assertEqual(summary.new_cards, 0)
        self.assertEqual(summary.verified_cuts, 0)

    def test_thirty_missing_in_full_read_is_one_mass_card(self):
        session = open_session()
        everyone = [contact(n) for n in range(70)]
        session.reconcile_contacts(ACCOUNT, everyone, ReadScopeView.FULL, 1000)
        summary = session.reconcile_contacts(
            ACCOUNT, everyone[:40], ReadScopeView.FULL, 2000
        )
        self.assertEqual(summary.new_cards, 1)
        self.assertFalse(summary.suspect_drop)

    def test_full_read_losing_most_of_the_account_is_suspect(self):
        session = open_session()
        everyone = [contact(n) for n in range(100)]
        session.reconcile_contacts(ACCOUNT, everyone, ReadScopeView.FULL, 1000)
        summary = session.reconcile_contacts(ACCOUNT, [], ReadScopeView.FULL, 2000)
        self.assertTrue(summary.suspect_drop)
        self.assertEqual(summary.new_cards, 0)
        self.assertEqual(summary.verified_cuts, 0)

    def test_account_removed_skips_the_suspect_guard(self):
        session = open_session()
        everyone = [contact(n) for n in range(100)]
        session.reconcile_contacts(ACCOUNT, everyone, ReadScopeView.FULL, 1000)
        summary = session.reconcile_contacts(
            ACCOUNT, [], ReadScopeView.ACCOUNT_REMOVED, 2000
        )
        self.assertFalse(summary.suspect_drop)
        self.assertEqual(summary.new_cards, 1)

    def test_linked_identifiers_are_taken_in(self):
        # The deck is not exposed over FFI yet; the merge itself is asserted
        # by the Rust test of the same name. Here: both records are taken in.
        session = open_session()
        summary = session.reconcile_contacts(
            ACCOUNT,
            [contact(1, linked=["id-2"]), contact(2)],
            ReadScopeView.FULL,
            1000,
        )
        self.assertEqual(summary.added, 2)
        self.assertEqual(summary.updated, 0)

    def test_edit_is_reported_as_updated(self):
        session = open_session()
        session.reconcile_contacts(ACCOUNT, [contact(1)], ReadScopeView.FULL, 1000)
        edited = contact(1)
        edited.phones = ["+15550000099"]
        summary = session.reconcile_contacts(ACCOUNT, [edited], ReadScopeView.FULL, 2000)
        self.assertEqual(summary.updated, 1)


if __name__ == "__main__":
    unittest.main()

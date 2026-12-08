"""Smoke tests for the scissors-ffi bindings, run through the generated
Python module (the same FFI the Swift app uses). Run via ffi/tests/run_python.sh.
"""

import json
import threading
import unittest

from scissors_ffi import (
    FfiError,
    LogStoreCallback,
    ScissorsSession,
    SessionConfig,
    SnapshotStoreCallback,
    StoreFailure,
)

ENTROPY = bytes(range(32))


class MemoryLog(LogStoreCallback):
    def __init__(self, entries=None, fail_read=False):
        self.entries = list(entries or [])
        self.fail_read = fail_read
        self.fail_append = False
        self.lock = threading.Lock()

    def append_durable(self, data):
        if self.fail_append:
            raise StoreFailure.Io(message="disk full")
        with self.lock:
            self.entries.append(bytes(data))

    def read_all(self):
        if self.fail_read:
            raise StoreFailure.Io(message="disk unreadable")
        with self.lock:
            return list(self.entries)

    def discard_last(self):
        with self.lock:
            self.entries.pop()


class MemorySnapshots(SnapshotStoreCallback):
    def __init__(self, data=None):
        self.data = data
        self.writes = 0
        self.lock = threading.Lock()

    def read(self):
        return self.data

    def write_atomic(self, data):
        with self.lock:
            self.data = bytes(data)
            self.writes += 1


def config():
    return SessionConfig(device_id="test-device", default_country="US", batch_seed=7)


def open_session(log=None, snapshots=None, entropy=ENTROPY):
    return ScissorsSession.open(
        config(), log or MemoryLog(), snapshots or MemorySnapshots(), entropy
    )


class SessionTests(unittest.TestCase):
    def test_first_open_is_empty(self):
        session = open_session()
        report = session.replay_report()
        self.assertEqual(report.applied, 0)
        self.assertEqual(report.skipped, 0)

    def test_open_writes_the_snapshot_once(self):
        log, snapshots = MemoryLog(), MemorySnapshots()
        open_session(log, snapshots)
        log.entries.append(b'{"v":99,"d":{}}')
        session = open_session(log, snapshots)
        self.assertEqual(session.replay_report().skipped, 1)
        self.assertEqual(snapshots.writes, 2)  # once per open
        self.assertEqual(json.loads(snapshots.data)["applied_log_entries"], 1)

    def test_missing_snapshot_with_a_logged_decision_is_refused(self):
        log, snapshots = MemoryLog(), MemorySnapshots()
        open_session(log, snapshots)
        log.entries.append(b'{"v":99,"d":{}}')
        with self.assertRaises(FfiError.SnapshotMissing) as caught:
            open_session(log, MemorySnapshots())
        self.assertEqual(caught.exception.log_entries, 1)
        self.assertEqual(len(log.entries), 1)  # the log is left alone

    def test_torn_last_entry_is_discarded_and_reported(self):
        log, snapshots = MemoryLog(), MemorySnapshots()
        open_session(log, snapshots)
        log.entries.append(b'{"v":1,"d":{"id":"ab')  # an append cut short
        session = open_session(log, snapshots)
        self.assertTrue(session.replay_report().torn_tail)
        self.assertEqual(log.entries, [])
        self.assertEqual(json.loads(snapshots.data)["applied_log_entries"], 0)
        self.assertFalse(open_session(log, snapshots).replay_report().torn_tail)

    def test_corrupt_entry_before_the_last_is_still_corrupt(self):
        log = MemoryLog([b"\xff", b'{"v":99,"d":{}}'])
        with self.assertRaises(FfiError.Corrupt):
            open_session(log, MemorySnapshots())

    def test_short_entropy_is_rejected(self):
        with self.assertRaises(FfiError.BadEntropy):
            open_session(entropy=bytes(31))

    def test_long_entropy_is_rejected(self):
        with self.assertRaises(FfiError.BadEntropy):
            open_session(entropy=bytes(33))

    def test_store_failure_is_an_error_not_a_crash(self):
        with self.assertRaises(FfiError.Store) as caught:
            open_session(log=MemoryLog(fail_read=True))
        self.assertIn("disk unreadable", caught.exception.message)

    def test_unexpected_callback_exception_is_a_store_error(self):
        class Broken(MemorySnapshots):
            def read(self):
                raise RuntimeError("not a StoreFailure")

        with self.assertRaises(FfiError.Store):
            open_session(snapshots=Broken())

    def test_newer_snapshot_is_refused(self):
        snapshots = MemorySnapshots(json.dumps({"version": 2}).encode())
        with self.assertRaises(FfiError.TooNew) as caught:
            open_session(snapshots=snapshots)
        self.assertEqual(caught.exception.found, 2)

    def test_unreadable_snapshot_is_corrupt(self):
        with self.assertRaises(FfiError.Corrupt):
            open_session(snapshots=MemorySnapshots(b"not json"))

    def test_save_writes_a_snapshot_that_reopens(self):
        log, snapshots = MemoryLog(), MemorySnapshots()
        open_session(log, snapshots).save()
        self.assertEqual(snapshots.writes, 2)  # open, then save
        self.assertEqual(json.loads(snapshots.data)["version"], 1)
        reopened = open_session(log, snapshots)
        self.assertEqual(reopened.replay_report().applied, 0)

    def test_snapshot_ahead_of_log_is_reported(self):
        snapshots = MemorySnapshots()
        open_session(MemoryLog(), snapshots).save()
        snap = json.loads(snapshots.data)
        snap["applied_log_entries"] = 3
        snapshots.data = json.dumps(snap).encode()
        with self.assertRaises(FfiError.LogBehindSnapshot) as caught:
            open_session(MemoryLog(), snapshots)
        self.assertEqual(caught.exception.applied, 3)
        self.assertEqual(caught.exception.found, 0)

    def test_failed_snapshot_write_is_a_store_error(self):
        class FailingAfterOpen(MemorySnapshots):
            def write_atomic(self, data):
                if self.writes >= 1:
                    raise StoreFailure.Io(message="disk full")
                super().write_atomic(data)

        session = open_session(snapshots=FailingAfterOpen())
        with self.assertRaises(FfiError.Store) as caught:
            session.save()
        self.assertIn("disk full", caught.exception.message)

    def test_failed_snapshot_write_on_open_is_a_store_error(self):
        class Failing(MemorySnapshots):
            def write_atomic(self, data):
                raise StoreFailure.Io(message="disk full")

        with self.assertRaises(FfiError.Store) as caught:
            open_session(snapshots=Failing())
        self.assertIn("disk full", caught.exception.message)

    def test_concurrent_calls_serialize(self):
        snapshots = MemorySnapshots()
        session = open_session(snapshots=snapshots)
        errors = []

        def work():
            try:
                for _ in range(50):
                    session.save()
            except Exception as e:  # noqa: BLE001 - collected and asserted below
                errors.append(e)

        threads = [threading.Thread(target=work) for _ in range(8)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(errors, [])
        self.assertEqual(snapshots.writes, 1 + 400)  # open, then the saves


if __name__ == "__main__":
    unittest.main()

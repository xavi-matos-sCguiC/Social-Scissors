# Plan 1 follow-ups — items routed to later plans

Author: Xaví

From the final whole-branch review of plan 1 (scissors-core) and its fix rounds. Each item names the plan it must land in.

## Plan 2 (iOS app) — first tasks
- Add `Session::reconcile_source(source, fresh, now)` so the app doesn't invent the decided/pending-cut closures; today `Reappeared` is effectively unreachable through `Session` after merges.
- Mass-disappearance card needs its "Review one by one" action (spec §6.7).
- Merge/split helpers still panic on bad input; return `Option`/`Result` before the UniFFI boundary (a panic aborts the app).
- Reappeared record also appears as a fresh node card; node cards with a pending Disappeared card are doubled. Hold them.

## Before the first durable write (plan 2 if it persists anything, else plan 3)
- Decide what `NodeId` means across launches: it is an insertion counter, so `CardRef::Node` is only stable if the graph is persisted with the log. Rebuilding from CNContactStore at launch would attach decisions to different people.
- Add a version envelope to the decision log JSON (§11.3: older apps read what they understand); today an unknown variant makes `open` fail as `Corrupt`.
- Verification key format changed during the fix wave (tag `v1`); bump or migrate once real logs exist. Queue gained serde-default fields; older builds can't read new queues.
- Graph serde round-trip test.
- Undo snapshots exist only in memory (undo of graph-changing decisions is refused after restart until snapshots persist).

## Plan 4 (sync and conflicts)
- A decided ConflictingEdit suppresses later genuinely new conflicts on the same record: carry the record's version in the card key.
- ConflictingEdit actions (KeepOneVersion/KeepBoth/Separate) have no graph effect yet.
- `CannotUndoGraphChanged` uses one session-wide counter; move to per-node generations.
- `recover_after_restart` resets other devices' Claimed tasks.
- Absorb-time OS merges are neither undoable nor replayed.

## Before importers / network clients (plans 5 and 6)
- Scale: `Session::pool()` took 1.7 s for 10k contacts + 2k Instagram and 9.2 s for 10k + 5k (release). Add a photo-hash index, name blocking, and cache the pool/signals between decisions; `latest_for` and `is_returning` are O(n²).
- "Shared mutuals" evidence is wrong: `min(a.mutuals, b.mutuals) >= 3` doesn't mean the two accounts share people. Add mutual-identity sets to `Record` or drop the rule and its card text.
- Large shared-value groups (a switchboard number) now become many arbitrary pair suggestions; drop evidence shared by more than the cap instead.
- `mark_verified` should only complete removal link-outs (not Report/BlockOrReport).
- Handles aren't percent-encoded in link builders; Mastodon instance unchecked.
- Unknown follower counts are treated as 0 (false "0 followers" claim and bot signal).
- `UnknownOutcome` on non-report tasks resets attempts with no backoff; jitter unclamped.
- NotFound on an undone delete counts as Done and queues a restore even if the contact was deleted elsewhere — revisit with real backends.
- Undo cancels Opened link-outs; offer a skippable Refollow instead. Undo of a Combine restores the kept copy too; undo of a PlatformLink has no keep-separate.
- Restore on network records before network reconciliation.
- `normalize_phone` ignores trunk-prefix-0 countries; 7-digit local numbers collide.
- `proptest` is declared but unused.

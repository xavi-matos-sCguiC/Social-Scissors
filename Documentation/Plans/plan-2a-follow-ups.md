# Plan 2a follow-ups — items routed to later plans

Author: Xaví

From the per-task reviews, the final whole-branch review and its fix wave on `plan-2a-core-bridge`. Items already fixed in 2a are not listed. Each item names where it must land.

## Plan 2b — blocking core tasks (do these before the app writes real data)

- **NodeIds must never be reused.** NodeIds come from a counter restored from the snapshot. If a snapshot write fails after a contacts re-read (`FfiError::NotSaved`) and the app then quits, a logged decision on a new person can later resolve to someone else who gets the same id. Derive node ids from the lowest record id, or log reconciles.
- **Re-ask after "changed since decision".** A delete/combine whose contact was edited after the swipe now stops (`stopped_for_verification`, detail `changed_since_decision`) but nobody is asked again. Add the card that re-asks (spec §11.1).
- **Read-only merge explanation.** §6.8: "only Keep both copies is offered, with a line explaining why" — add the string to `labels.rs` and a field on `CardView`.
- **Mass card size.** A mass-disappearance `CardView` lists every record in `people` (can be thousands per batch); cap it and add a count.
- **Combine copies in the suspect-drop guard.** Deleted combine copies count as unexpected losses (false `suspect_drop`) and are never marked verified gone; extend the cut exclusion and `mark_verified` to combine copies.

## Plan 2b — app work the bridge expects

- `suspect_drop` UI, and a re-read with `ReadScope.AccountRemoved` when the app knows an account is really gone (confirm the §6.7 behavior with the spec owner).
- Recovery UI for `FfiError.SnapshotMissing`, `LogBehindSnapshot`, `Store` on open, and `NotSaved` (recorded but not saved).
- A Swift helper that maps non-`FfiError` errors (Rust panics arrive as the fileprivate `UniffiInternalError`) to an app-level internal error.
- Log store: `appendDurable` must be atomic and fsynced; `discardLast` drops a torn tail. One session per store pair (no app extension opening the same stores).
- Swift computes `contactVersion(input:)` before claiming a delete and passes the precondition.
- `wait_reason` keys to show: `waiting_for_backup`, `waiting_for_combine`, `backup_failed`, `combine_failed`, `missing_backup`, `missing_combine`, plus core wait reasons.
- iOS deployment floor is provisional at 18 (`Package.swift` and `IPHONEOS_DEPLOYMENT_TARGET`).

## Later plans

- **Performance (before plan 5):** every swipe rebuilds the whole pool (~35–40 ms at 10k contacts) and writes the whole snapshot (~6 MB); add a pool cache and incremental snapshots/compaction. `Queue::hold` is O(tasks²); index tasks by decision.
- **Queue edge cases:** a combine claimed `AlreadyGone` leaves its copy deletes stuck as `combine_failed` with no needs-attention entry; `mark_changed` on a running combine can stop its own retry; `mark_done` doesn't check holds (restrict to NeedsUser kinds); `Changed` on non-delete tasks now reads "changed_since_decision".
- **Log:** `discard_last` erases a damaged entry that was already acknowledged before `LogBehindSnapshot` refuses the open (forensic bytes lost); unknown entries' ids aren't tracked for duplicate rejection (plan 4); envelope literal duplicated in tests.
- **Deck:** merge cards containing a person with an open verification card aren't held; the FFI's `open_card` duplicates the core hold rule (move it into core); `last_guard` is cleared only when `decide` succeeds; a stale node handle can name a node that gained records through an OS join.
- **ConflictingEdit** cards have no producer through `reconcile_source` (plan 4: define "both sides edited" after a combine).
- **Tests and tidying:** Bot card / GrowShrink guard end to end once network input exists; the concurrency test can't prove serialization; `covers()` rebuilds mass children on every absorb; `version_hash` covers only the chosen display name; jitter derived from task id; "Back up 1 original" wording pass against §4; `build-apple.sh` builds the host crate twice and has no preflight.

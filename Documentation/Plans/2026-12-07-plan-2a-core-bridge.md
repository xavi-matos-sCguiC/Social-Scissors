# Plan 2a — Core persistence, reconciliation and the Swift bridge

Author: Xaví

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `scissors-core` ready for the iOS app: decisions survive relaunches and crashes, contact re-reads go through one call, and the whole Session is reachable from Swift through generated UniFFI bindings.

**Architecture:** The core stays pure (no I/O, no clock, no RNG of its own). It gains a versioned, crash-safe persisted form (append-only decision log + session snapshot) and a `reconcile_source` entry point. A new crate `scissors-ffi` wraps `Session` in a thread-safe UniFFI object, mirrors only the view types Swift needs, and takes storage as callback interfaces the app implements. Plan 2b (the SwiftUI app) consumes the generated Swift package; it is written separately and built in Xcode on Xaví's Mac.

**Tech Stack:** Rust 2021, `serde`/`serde_json`, `uniffi = "0.33"` (proc-macro mode, no UDL), Python 3 for the bindings smoke test on Linux, a shell script that builds the XCFramework on macOS.

**Spec:** `Documentation/Social-Scissors-Design.md`. Also read `Documentation/Plans/plan-1-follow-ups.md` (this plan closes its "Plan 2" and "Before the first durable write" sections).

## Global Constraints

- The core does no I/O and owns no clock or entropy; time arrives as `Timestamp` arguments, entropy as bytes from the app.
- §11.1: a decision is durable (written to the log store) before it is acknowledged or applied.
- §11.3: older apps read what they understand — an unknown log entry is kept and skipped, never fatal.
- §11.4: restart recovery runs before anything else on launch (`Queue::recover_after_restart`).
- §6.7: every disappearance becomes a verified cut or a verification card; 20 or more at once become one mass-disappearance card.
- No graph data leaves the device; the FFI layer never logs record contents.
- Persisted keys are stable contracts: `CardRef`, verification keys (`v1` tag), record ids `contacts:<CNContact.identifier>`. Golden tests guard each.
- Wording lives in the core (`labels.rs`, `wording.rs`, `guards.rs`); Swift shows the strings it is given.
- All existing tests keep passing; `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` clean in every crate.
- Commit messages follow `Documentation/Procedures/commit-messages-public.md`: no `Co-Authored-By` or other tool trailers; credit goes in `CONTRIBUTIONS.md`. (This replaces the commit trailer this plan first asked for.)

## Decisions this plan makes

- **NodeId across launches:** NodeIds stay counter-based (`n0000000001`). They are stable because the graph is persisted in the session snapshot together with `next_node`; the app never rebuilds the graph from Contacts at launch — it restores the snapshot, then calls `reconcile_source` with a fresh read. (Follow-ups: "what NodeId means".)
- **Saving in plan 2:** the log and snapshot are written to the app container by the Swift adapter with iOS Data Protection; plan 3 replaces the stores with end-to-end encrypted ones behind the same callback interfaces.
- **Limited contacts access (iOS 18+):** a read can be partial. `ReadScope::Limited` reads add and update but never produce disappearances.
- **Bridge shape:** `scissors-ffi` mirrors view types; core types get no UniFFI derives. Swift refers to cards by an opaque `handle` (the card's `CardRef`, JSON-encoded) that the core resolves against the live pool.

## Review Focus

1. App killed after the log append but before the snapshot write → on relaunch the decision is applied exactly once (graph effect and tasks), not zero or twice. (Task 4)
2. A log written by a newer app version holds an action this build doesn't know → the app opens, shows the rest, and keeps the unknown entry byte-for-byte on rewrite. (Task 2)
3. Contacts permission is "limited" (iOS 18) or a read returns far fewer contacts than before → no mass disappearance from a partial read. (Task 5)
4. The user edits or deletes a contact in the Contacts app while its card is on screen, then swipes → `decide` returns a typed `UnknownCard` error to Swift, never a panic or a wrong person. (Task 9)
5. Swift calls the session from two threads at once (UI swipe + background queue processing) → calls serialize, no deadlock, and a store write failure comes back as an error, not a crash. (Task 8)

---

## File Structure

```
Cargo.toml                         workspace: members += "ffi"
core/src/graph.rs                  merge/split return Result (T1)
core/src/decisions/log.rs          versioned envelope, Unknown entries (T2)
core/src/persist.rs        (new)   SessionSnapshot, SNAPSHOT_VERSION (T3, T4)
core/src/session.rs                snapshot/restore, replay, reconcile_source,
                                   review-one-by-one, doubled-card hold (T3–T7)
core/src/deck/batch.rs             hold rule for doubled cards (T7)
ffi/Cargo.toml             (new)   scissors-ffi, crate-type ["lib","cdylib","staticlib"]
ffi/src/lib.rs             (new)   uniffi::setup_scaffolding!, ScissorsSession (T8)
ffi/src/stores.rs          (new)   callback interfaces LogStoreCallback, SnapshotStoreCallback (T8)
ffi/src/views.rs           (new)   CardView, PersonView, LabelsView, GuardView, TaskView… (T9, T11)
ffi/src/contacts.rs        (new)   ContactInput → Record (T10)
ffi/src/errors.rs          (new)   FfiError (T8)
ffi/uniffi-bindgen.rs      (new)   bindgen binary entry (T8)
ffi/tests/python/          (new)   smoke tests run against generated Python bindings (T8–T11)
scripts/build-apple.sh     (new)   XCFramework + Swift package (T12)
apple/ScissorsCore/        (new)   Package.swift + generated Swift (T12, generated, committed)
```

---

### Task 1: Panic-free graph mutations

Follow-up: "Merge/split helpers still panic on bad input" — a panic across FFI aborts the app.

**Files:** Modify `core/src/graph.rs`, callers in `core/src/session.rs`; tests in `graph.rs`.

**Interfaces:**
- Produces: `pub enum GraphError { NoSuchNode(NodeId), NothingToMerge }` (thiserror); `Graph::merge(&mut self, nodes: &[NodeId]) -> Result<NodeId, GraphError>`; `Graph::split(&mut self, node: &NodeId) -> Result<Vec<NodeId>, GraphError>`; `Graph::add_soft_link(...) -> Result<(), GraphError>`.

- [ ] **Step 1: Failing tests** — `merge_of_unknown_nodes_is_an_error`: `merge(&[NodeId("n9".into())])` → `Err(GraphError::NothingToMerge)`, graph unchanged (`==` clone). `split_of_unknown_node_is_an_error` → `Err(NoSuchNode(..))`. `soft_link_on_unknown_node_is_an_error` → `Err(NoSuchNode(..))` (today a silent no-op).
- [ ] **Step 2: Run** `cargo test -p scissors-core graph::` — expect compile failure / FAIL.
- [ ] **Step 3: Implement.** Replace every `expect`/`unwrap` in `graph.rs` with `GraphError`. In `session.rs`, a `GraphError` during `apply_graph_effect` or `absorb` maps to a new `SessionError::Graph(#[from] GraphError)`; `decide` validates first, so in practice it is unreachable — keep `debug_assert!` beside it. `grep -n "expect(\|unwrap()" core/src/graph.rs` must print nothing.
- [ ] **Step 4: Run** full `cargo test`, clippy, fmt — PASS.
- [ ] **Step 5: Commit** `fix(core): graph mutations return errors instead of panicking`.

### Task 2: Versioned decision-log envelope

**Files:** Modify `core/src/decisions/log.rs`; tests there.

**Interfaces:**
- Produces: `pub const LOG_FORMAT: u32 = 1;` entries serialize as `{"v":1,"d":<Decision>}`; `pub enum LogEntry { Known(Decision), Unknown { index: usize, raw: Vec<u8> } }`; `DecisionLog::entries(&self) -> &[LogEntry]`; `DecisionLog::decisions()` keeps returning only known ones (now `Vec<&Decision>` or an iterator — update callers); `DecisionLog::unknown_count(&self) -> usize`.

- [ ] **Step 1: Failing tests:**
  - `entries_are_written_with_a_version_envelope`: append one decision to `MemoryLogStore`; `serde_json::from_slice::<serde_json::Value>(&store.entries[0])["v"] == 1`.
  - `unknown_action_is_kept_and_skipped`: store holds a valid entry, then `br#"{"v":1,"d":{"id":"ff","card":{"Node":"n0000000001"},"action":{"Teleport":{}},"at":5,"device":"d","undoes":null}}"#`, then another valid entry → `open` succeeds, `decisions().len() == 2`, `unknown_count() == 1`, and `entries()[1]` is `Unknown` with the exact bytes.
  - `newer_format_version_is_kept_and_skipped`: an entry with `"v":2` → `Unknown`, not `Corrupt`.
  - `bytes_that_are_not_json_are_still_corrupt`: `b"\xff\x00"` → `Err(LogError::Corrupt { index })`.
  - `latest_for_ignores_unknown_entries`.
- [ ] **Step 2: Run** `cargo test -p scissors-core decisions::log` — FAIL.
- [ ] **Step 3: Implement.** Decode in two stages: `{"v": u32, "d": serde_json::Value}` (failure → `Corrupt`), then `Decision` from `d` only when `v == LOG_FORMAT` (failure → `Unknown`). No migration of pre-envelope bytes: no persisted logs exist yet (follow-ups).
- [ ] **Step 4: Run** full suite — PASS.
- [ ] **Step 5: Commit** `feat(core): versioned log envelope; unknown entries are kept and skipped`.

### Task 3: Session snapshot and restore

Follow-ups: graph serde round-trip; undo snapshots only in memory.

**Files:** Create `core/src/persist.rs`; modify `core/src/session.rs`, `core/src/lib.rs`; derive `Serialize, Deserialize` on `GraphUndo`, `UndoInfo`, `GuardSession`, `CalibrationHistory` where missing.

**Interfaces:**
- Produces:
  ```rust
  pub const SNAPSHOT_VERSION: u32 = 1;
  pub struct SessionSnapshot {          // Serialize + Deserialize
      pub version: u32,
      pub applied_log_entries: usize,   // log entries (known + unknown) reflected in this state
      pub graph: Graph,
      pub queue: Queue,
      pub verifications: Vec<Card>,
      pub undo: BTreeMap<DecisionId, UndoInfo>,
      pub guards: GuardSession,
      pub history: CalibrationHistory,
      pub generation: u64,
      pub batch_seed: u64,
  }
  pub enum RestoreError { TooNew { found: u32 }, Corrupt(String), Log(LogError) }
  impl<S: LogStore> Session<S> {
      pub fn snapshot(&self) -> SessionSnapshot;
      pub fn to_snapshot_bytes(&self) -> Vec<u8>;            // serde_json
      pub fn restore(bytes: Option<&[u8]>, log: DecisionLog<S>, device: DeviceId,
                     ids: Box<dyn RngCore + Send>, default_country: String)
          -> Result<Self, RestoreError>;                    // None = first launch, empty graph
  }
  ```
- `restore` always calls `queue.recover_after_restart()` before returning (§11.4).

- [ ] **Step 1: Failing tests** (in `core/tests/persist.rs`, reuse `tests/common`):
  - `graph_round_trips_through_json` (follow-up): build the session_flow fixture graph with a merge and a soft link; `serde_json` round trip `==`.
  - `restore_brings_back_graph_queue_and_cards`: decide Cut on Greg, `to_snapshot_bytes`, restore with the same store → same `graph()`, same pending task ids, same `pool(now)` card refs.
  - `undo_works_after_restore`: SamePerson merge → snapshot → restore → `undo_last` is `Ok` and the two nodes are separate again (today `CannotUndoAfterRestart`).
  - `newer_snapshot_is_refused`: bytes with `"version": 2` → `Err(RestoreError::TooNew { found: 2 })`.
  - `restore_recovers_running_tasks`: claim a DeleteContact (Running), snapshot, restore → task is `RetryAt` (or `RecheckAfterUndo`/`SentUnconfirmed` per existing rules), never `Running`.
  - `first_launch_restore_is_empty`: `restore(None, …)` → empty graph, empty queue.
- [ ] **Step 2: Run** `cargo test -p scissors-core --test persist` — FAIL.
- [ ] **Step 3: Implement** in `persist.rs`; `Session` gains private `batch_seed` so the RNG is re-seeded deterministically on restore (`seed ^ applied_log_entries`). `CannotUndoAfterRestart` stays in the enum for undo entries missing from an old snapshot.
- [ ] **Step 4: Run** full suite — PASS.
- [ ] **Step 5: Commit** `feat(core): session snapshot and restore`.

### Task 4: Crash-safe restore (replay past the snapshot)

**Files:** Modify `core/src/session.rs`, `core/src/persist.rs`; tests in `core/tests/persist.rs`.

**Interfaces:**
- Consumes: Task 3. Produces: `restore` replays log entries with index `>= applied_log_entries`; `Session::applied_log_entries(&self) -> usize`.

- [ ] **Step 1: Failing tests:**
  - `decision_logged_but_not_snapshotted_is_applied_once`: snapshot at log length 1; decide Cut on Greg (log length 2) without snapshotting; restore from the old snapshot → Greg's DeleteContact task exists exactly once, Greg's card not in the pool, `applied_log_entries() == 2`.
  - `merge_logged_but_not_snapshotted_is_applied_once`: same with SamePerson(SoftLink) → nodes merged once.
  - `undo_logged_but_not_snapshotted_is_replayed`: decide, snapshot, undo (no snapshot), restore → state equals "never decided" plus compensation tasks.
  - `replaying_a_decision_for_a_card_that_no_longer_resolves_is_skipped`: replay an entry whose node is gone → skipped, counted in a returned `ReplayReport { applied, skipped }`.
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement.** Factor the body of `decide` after the log write into `fn apply_logged(&mut self, d: &Decision, now: Timestamp)` and reuse it from replay; resolve each replayed `CardRef` against the current pool + verifications. Replay never re-runs guards or validation (the decision was already accepted). Unknown entries advance the counter without effect. `restore` returns `(Self, ReplayReport)`.
- [ ] **Step 4: Run** full suite — PASS.
- [ ] **Step 5: Commit** `feat(core): replay decisions logged after the last snapshot`.

### Task 5: `Session::reconcile_source`

Follow-up: Plan 2 shouldn't invent the `decided`/`pending_cut` closures; `Reappeared` must be reachable.

**Files:** Modify `core/src/session.rs`, `core/src/integrity.rs`; tests in `core/tests/session_flow.rs`.

**Interfaces:**
- Produces:
  ```rust
  pub enum ReadScope { Full, Limited }
  pub struct SourceSummary { pub added: usize, pub updated: usize, pub verified_cuts: usize, pub new_cards: usize }
  impl<S: LogStore> Session<S> {
      pub fn reconcile_source(&mut self, source: &Source, fresh: Vec<Record>, scope: ReadScope, now: Timestamp) -> SourceSummary;
  }
  ```
- `decided(record)` = the latest final decision on the card of the node that holds the record now, or — for records removed from the graph after a verified cut — the decision recorded when it was removed (keep a `BTreeMap<RecordId, (Action, Timestamp)>` of removed records' last decisions in the session and the snapshot). `pending_cut(record)` = an unsettled DeleteContact/DeleteTelegramContact/LinkOut removal for the record.

- [ ] **Step 1: Failing tests:**
  - `reappeared_contact_after_verified_cut_gets_a_card`: Cut Greg → mark task done → reconcile without Greg (verified cut, record removed) → reconcile with Greg again → one `Reappeared` card.
  - `reappeared_after_merge_uses_the_merged_nodes_decision`: merge Greg's two records, Cut the merged node, remove both, one reappears → `Reappeared`.
  - `limited_read_never_reports_disappearances`: graph has 30 contacts; `reconcile_source(.., 5 of them, ReadScope::Limited, ..)` → `new_cards == 0`, no verification cards, the other 25 still in the graph.
  - `limited_read_still_adds_and_updates`: a new contact and an edited one in a Limited read → `added == 1`, `updated == 1`.
  - `full_read_matches_reconcile_plus_absorb`: same inputs through the old path and the new one → identical pool.
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement.** `reconcile_source` = collect `known` for that source from the graph + build the two closures + `integrity::reconcile` + `absorb`. For `Limited`, pass `fresh ∪ (known records not in fresh)` so nothing looks missing. Bump `generation` only when the graph changed (existing rule).
- [ ] **Step 4: Run** full suite — PASS.
- [ ] **Step 5: Commit** `feat(core): reconcile_source with full and limited reads`.

### Task 6: "Review one by one" on mass disappearance (§6.7)

**Files:** Modify `core/src/decisions/types.rs`, `core/src/session.rs` (`validate`, `apply_logged`), `core/src/deck/labels.rs`; tests in `session_flow.rs`.

**Interfaces:**
- Produces: `Action::ReviewIndividually` (valid only on a `MassDisappearance` card). Applying it replaces the mass card with one `Disappeared { decided_keep_at: None }` card per record, each with the same `at`. Labels for the mass card gain this action's copy: `"Review one by one"`.

- [ ] **Step 1: Failing tests:**
  - `review_one_by_one_expands_the_mass_card`: 25 records disappear → 1 mass card; `decide(ReviewIndividually)` → `Recorded { tasks: 0 }`; pool then holds 25 `Disappeared` cards and no mass card.
  - `review_one_by_one_is_rejected_elsewhere`: on a Node card → `InvalidDecision(ActionNotForCard)`.
  - `undo_review_one_by_one_brings_the_mass_card_back` (when none of the 25 was decided yet).
  - `review_one_by_one_survives_restore` (snapshot + replay).
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement.** New verification cards go into `verifications`; undo removes the undecided ones and restores the mass card (refuse with `CannotUndoGraphChanged` if any child was decided — reuse the variant).
- [ ] **Step 4: Run** full suite — PASS.
- [ ] **Step 5: Commit** `feat(core): review a mass disappearance one by one`.

### Task 7: Hold doubled cards

Follow-up: a reappeared record also shows as a fresh node card; a node with an open Disappeared card shows twice.

**Files:** Modify `core/src/session.rs` (`pool`), `core/src/deck/batch.rs` if the hold lives there.

**Interfaces:** `CardPool.held_records` (existing) also receives every record on an open verification card.

- [ ] **Step 1: Failing tests:** `reappeared_record_is_not_also_a_node_card`; `node_with_open_disappeared_card_is_held` (both: batch over many seeds never contains both cards for the same record); `held_node_returns_after_the_verification_is_decided`.
- [ ] **Step 2–4:** Run (FAIL) → implement → full suite PASS.
- [ ] **Step 5: Commit** `fix(core): one card per person while a verification is open`.

### Task 8: `scissors-ffi` crate, stores and the session object

**Files:** Create `ffi/Cargo.toml`, `ffi/src/{lib.rs,stores.rs,errors.rs}`, `ffi/uniffi-bindgen.rs`, `ffi/tests/python/test_session.py`, `ffi/tests/run_python.sh`; modify root `Cargo.toml`.

**Interfaces:**
- `ffi/Cargo.toml`: `[lib] crate-type = ["lib", "cdylib", "staticlib"]`, `name = "scissors_ffi"`; deps `scissors-core = { path = "../core" }`, `uniffi = { version = "0.33", features = ["cli"] }`, `thiserror`, `serde_json`, `rand_chacha`; `[[bin]] name = "uniffi-bindgen" path = "uniffi-bindgen.rs"`.
- Callback interfaces (implemented in Swift by plan 2b, in Python by the smoke tests):
  ```rust
  #[uniffi::export(with_foreign)]
  pub trait LogStoreCallback: Send + Sync {
      fn append_durable(&self, bytes: Vec<u8>) -> Result<(), StoreFailure>;
      fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreFailure>;
  }
  #[uniffi::export(with_foreign)]
  pub trait SnapshotStoreCallback: Send + Sync {
      fn read(&self) -> Result<Option<Vec<u8>>, StoreFailure>;
      fn write_atomic(&self, bytes: Vec<u8>) -> Result<(), StoreFailure>;
  }
  #[derive(uniffi::Error)] pub enum StoreFailure { Io { message: String } }
  ```
- Session object:
  ```rust
  #[derive(uniffi::Record)] pub struct SessionConfig { pub device_id: String, pub default_country: String, pub batch_seed: u64 }
  #[derive(uniffi::Object)] pub struct ScissorsSession { inner: Mutex<State> }   // State owns Session<CallbackLog> + snapshot store
  #[uniffi::export] impl ScissorsSession {
      #[uniffi::constructor]
      pub fn open(config: SessionConfig, log: Arc<dyn LogStoreCallback>, snapshots: Arc<dyn SnapshotStoreCallback>,
                  entropy: Vec<u8>) -> Result<Arc<Self>, FfiError>;   // entropy: 32 bytes from SecRandomCopyBytes → ChaCha20Rng for ids
      pub fn replay_report(&self) -> ReplayReportView;
      pub fn save(&self) -> Result<(), FfiError>;                       // writes snapshot via write_atomic
  }
  #[derive(uniffi::Error)] pub enum FfiError { Store { message: String }, TooNew { found: u32 }, Corrupt { message: String },
      UnknownCard, UnknownTask, WrongTaskState, NothingToUndo, CannotUndo { reason: String }, InvalidDecision { reason: String }, BadEntropy, Internal { message: String } }
  ```
- Every mutating export (`decide`, `undo_last`, `reconcile_contacts`, queue transitions) ends by calling `save()`; a failed snapshot write is returned as `FfiError::Store` but the log entry already stands (Task 4 recovers it).
- Callbacks are invoked while the mutex is held; document on both traits that implementations must not call back into `ScissorsSession`.

- [ ] **Step 1: Failing tests** (`ffi/tests/python/test_session.py`, run by `ffi/tests/run_python.sh`, which builds the cdylib, runs `cargo run --bin uniffi-bindgen generate --library target/debug/libscissors_ffi.so --language python --out-dir target/py`, then `python3 -m unittest`):
  - `test_first_open_is_empty` — in-memory Python stores; `replay_report().applied == 0`.
  - `test_short_entropy_is_rejected` — 31 bytes → `FfiError.BadEntropy`.
  - `test_store_failure_is_an_error_not_a_crash` — log store raising `StoreFailure.Io` on append → the later `decide` (Task 9) raises `FfiError.Store`; for this task, `open` with a failing `read_all` raises `FfiError.Store`.
  - `test_newer_snapshot_is_refused` — snapshot store returns `{"version":2}` → `FfiError.TooNew(found=2)`.
  - `test_concurrent_calls_serialize` — 8 Python threads × 50 `save()` calls → no exception, snapshot store saw 400 writes.
  - Rust unit test `panics_become_internal_errors`: a debug-only export that panics returns `FfiError::Internal` (UniFFI catches panics; assert the generated behavior once, then remove the export behind `#[cfg(test)]`).
- [ ] **Step 2: Run** `bash ffi/tests/run_python.sh` — FAIL.
- [ ] **Step 3: Implement.** `CallbackLog` adapts `LogStoreCallback` to core `LogStore`. `open` = read snapshot → `DecisionLog::open` → `Session::restore` (Tasks 3–4).
- [ ] **Step 4: Run** `bash ffi/tests/run_python.sh`, `cargo test --workspace`, clippy, fmt — PASS.
- [ ] **Step 5: Commit** `feat(ffi): scissors-ffi crate with callback stores and session object`.

### Task 9: Deck surface over FFI

**Files:** Create `ffi/src/views.rs`; modify `ffi/src/lib.rs`; tests `ffi/tests/python/test_deck.py`, Rust unit tests in `views.rs`.

**Interfaces:**
- ```rust
  #[derive(uniffi::Enum)] pub enum CardKindView { Verification, Merge, Bot, Unclear, Stale, Fresh }
  #[derive(uniffi::Record)] pub struct PersonView { pub record_id: String, pub display_name: Option<String>, pub handle: Option<String>,
      pub source_label: String /* "Contacts · iCloud" or network display name */, pub account_id: Option<String>,
      pub read_only: bool, pub phones: Vec<String>, pub emails: Vec<String>, pub default_avatar: bool }
  #[derive(uniffi::Record)] pub struct LabelsView { pub right: String, pub left: String, pub up: String, pub down: String }
  #[derive(uniffi::Record)] pub struct CardView { pub handle: String, pub kind: CardKindView, pub title: String,
      pub people: Vec<PersonView>, pub evidence: Vec<String>, pub returning: bool, pub labels: LabelsView,
      pub needs_answer: bool, pub verification: Option<String> /* "disappeared" | "reappeared" | "conflicting-edit" | "mass-disappearance" */ }
  #[derive(uniffi::Enum)] pub enum ActionInput { Keep { confirmed: bool }, Cut { confirmed: bool, report: bool, already_removed_on: Option<String> },
      Later, Check, SameAsSoftLink, SameAsPlatformLink, Combine { chosen: Vec<String>, keep_in_account: String },
      DifferentPeople, Restore, LetGo, KeepOneVersion { record_id: String }, KeepBoth, Separate, ReviewIndividually,
      Answer { frequency: FrequencyView, channels: Vec<ChannelView> } }
  #[derive(uniffi::Record)] pub struct GuardView { pub title: String, pub body: String, pub confirm: String, pub mistake: String, pub animation: GuardAnimation /* Shake | GrowShrink */ }
  #[derive(uniffi::Enum)] pub enum DecideResult { Recorded { tasks: u32 }, NeedsConfirmation { guard_view: GuardView }, NeedsAnswerFirst }
  #[derive(uniffi::Record)] pub struct BreakView { pub title: String, pub body: String, pub playful: bool }
  impl ScissorsSession {
      pub fn next_batch(&self, now: i64) -> Vec<CardView>;
      pub fn decide(&self, handle: String, action: ActionInput, now: i64) -> Result<DecideResult, FfiError>;
      pub fn mistake(&self) -> Option<BreakView>;   // the user tapped "my mistake" on the last guard
      pub fn keep_going(&self);
      pub fn undo_last(&self, now: i64) -> Result<(), FfiError>;
  }
  ```
- `handle` = `serde_json::to_string(&card_ref(card))`. `decide` resolves the handle against `pool(now)` + verifications; no match → `FfiError::UnknownCard`. Network names in `already_removed_on` use the H1 stable strings from `deck/cards.rs` (`network_key`); unknown string → `InvalidDecision`.
- Strings come from `card_title`, `labels`, `guard_copy`, `break_copy`; evidence from `MergeSuggestion` evidence and `BotAssessment` reasons. The FFI never formats user copy itself.

- [ ] **Step 1: Failing tests:**
  - Rust `handle_round_trips_for_every_card_kind` (one card of each `CardKind` + each verification kind).
  - Rust `action_input_maps_to_core_action` — table test for every `ActionInput` variant.
  - Python `test_batch_has_ten_cards_with_labels` (fixture: 40 contacts via `reconcile_contacts` from Task 10 — if Task 10 isn't done yet, seed through a `#[cfg(feature = "test-fixtures")]` export `load_fixture_contacts(n)`).
  - Python `test_cut_on_familiar_returns_guard_with_shake`.
  - Python `test_stale_handle_is_unknown_card` (Review Focus 4): take a card, reconcile the contact away (Full read), decide on the old handle → `FfiError.UnknownCard`.
  - Python `test_decide_then_reopen_keeps_the_decision` — reopen `ScissorsSession` on the same Python stores; the card is gone from `next_batch`.
  - Python `test_log_failure_surfaces_as_store_error` (Review Focus 5).
- [ ] **Step 2–4:** Run (FAIL) → implement → `run_python.sh` + workspace tests PASS.
- [ ] **Step 5: Commit** `feat(ffi): deck views, decide, guards and undo`.

### Task 10: Contacts input and reconcile over FFI

**Files:** Create `ffi/src/contacts.rs`; modify `ffi/src/lib.rs`; tests in `contacts.rs` and `ffi/tests/python/test_contacts.py`.

**Interfaces:**
- ```rust
  #[derive(uniffi::Record)] pub struct AccountInput { pub id: String /* CNContainer.identifier */, pub display: String, pub read_only: bool }
  #[derive(uniffi::Record)] pub struct ContactInput { pub identifier: String /* CNContact.identifier */, pub given_name: String, pub family_name: String,
      pub organization: String, pub nickname: String, pub phones: Vec<String>, pub emails: Vec<String>,
      pub thumbnail_sha256_prefix: Option<u64> /* first 8 bytes of SHA-256(thumbnailImageData), big-endian */,
      pub linked_identifiers: Vec<String> /* unified-contact members, for os_joined */ }
  #[derive(uniffi::Enum)] pub enum ReadScopeView { Full, Limited }
  #[derive(uniffi::Record)] pub struct SourceSummaryView { pub added: u32, pub updated: u32, pub verified_cuts: u32, pub new_cards: u32 }
  impl ScissorsSession {
      pub fn reconcile_contacts(&self, account: AccountInput, contacts: Vec<ContactInput>, scope: ReadScopeView, now: i64) -> Result<SourceSummaryView, FfiError>;
  }
  ```
- Mapping (pins the persisted record id): `RecordId = "contacts:" + identifier`; `native_id = identifier`; `display_name` = "given family" trimmed, else organization, else nickname, else `None`; `default_avatar = false`; `photo_hash = thumbnail_sha256_prefix`; `version` = hash of the mapped fields so edits are detected; all network-only fields `None`/0.

- [ ] **Step 1: Failing tests:**
  - Rust `record_id_golden`: identifier `"ABC-123:ABPerson"` → `RecordId("contacts:ABC-123:ABPerson")`.
  - Rust `display_name_falls_back_to_organization_then_nickname`.
  - Rust `edit_changes_version_and_same_input_does_not`.
  - Python `test_limited_read_never_floods_disappearances` (Review Focus 3): 30 contacts Full, then 5 Limited → `new_cards == 0`.
  - Python `test_thirty_missing_in_full_read_is_one_mass_card`.
  - Python `test_linked_identifiers_merge_into_one_person`.
- [ ] **Step 2–4:** Run (FAIL) → implement → PASS.
- [ ] **Step 5: Commit** `feat(ffi): contacts input and reconcile`.

### Task 11: Queue surface over FFI

**Files:** Modify `ffi/src/views.rs`, `ffi/src/lib.rs`; tests `ffi/tests/python/test_queue.py`.

**Interfaces:**
- ```rust
  #[derive(uniffi::Enum)] pub enum TaskKindView { Backup { record_ids: Vec<String> }, DeleteContact { record_id: String, combine_copy: bool },
      RestoreContact { record_id: String }, CombineContacts { into_account: String, record_ids: Vec<String> },
      PlatformLink { record_ids: Vec<String> }, SoftLink { record_ids: Vec<String> }, ApiReport { record_id: String, network: String },
      LinkOut { record_id: String, network: String, url: Option<String>, confidence: String }, ManualContactRemoval { record_id: String, account: String },
      VerifyRemoval { record_id: String }, Other { label: String } }
  #[derive(uniffi::Record)] pub struct TaskView { pub id: String, pub kind: TaskKindView, pub label: String /* task_label */,
      pub needs_user: bool, pub state: String /* stable lowercase state name */, pub detail: Option<String> }
  #[derive(uniffi::Enum)] pub enum TaskErrorInput { Offline, Transient, RateLimited { retry_after_secs: i64 }, AuthExpired { network: String },
      Forbidden { network: String }, NotFound, UnknownOutcome, ChangedSinceDecision, PermissionDenied }   // 1:1 with core TaskError
  #[derive(uniffi::Enum)] pub enum PreconditionView { Ok, AlreadyGone, Changed }                     // 1:1 with core Precondition
  #[derive(uniffi::Enum)] pub enum ClaimView { Run, AlreadyDone, StoppedForVerification, Undone }    // 1:1 with core ClaimOutcome
  #[derive(uniffi::Record)] pub struct ProcessingPlanView { pub background: Vec<String>, pub user_steps: Vec<String>, pub recheck: Vec<String> }
  impl ScissorsSession {
      pub fn tasks(&self) -> Vec<TaskView>;
      pub fn start_processing(&self) -> ProcessingPlanView;
      pub fn claim(&self, task_id: String, precondition: PreconditionView) -> Result<ClaimView, FfiError>;
      pub fn task_succeeded(&self, task_id: String) -> Result<(), FfiError>;
      pub fn task_failed(&self, task_id: String, error: TaskErrorInput, now: i64) -> Result<(), FfiError>;
      pub fn mark_opened(&self, task_id: String) -> Result<(), FfiError>;
      pub fn mark_done(&self, task_id: String) -> Result<(), FfiError>;
      pub fn mark_skipped(&self, task_id: String) -> Result<(), FfiError>;
      pub fn due_retries(&self, now: i64) -> Vec<String>;
      pub fn pending_count(&self) -> u32;
  }
  ```
- `TaskErrorInput`, `PreconditionView` and `ClaimView` map one-to-one onto core `TaskError`, `Precondition` and `ClaimOutcome` (network strings via `network_key`). The app re-reads the record from CNContactStore right before claiming and passes the result as `precondition`; the FFI wraps it in a `PreconditionCheck` that returns that value. `QueueError::UnknownTask` → new `FfiError::UnknownTask`; `NotClaimable`/`WrongState` → new `FfiError::WrongTaskState`.

- [ ] **Step 1: Failing tests:**
  - Rust `task_error_mapping_is_total`, `precondition_and_claim_mapping_is_total` (tables).
  - Python `test_cut_contact_runs_backup_then_delete` — Cut a contact, `start_processing` lists backup + delete; claim/succeed both; `pending_count() == 0`.
  - Python `test_undo_while_running_queues_restore` (plan-1 Critical 1, end to end through FFI).
  - Python `test_restart_mid_task_never_resends_report` (plan-1 Critical 2, through reopen).
  - Python `test_unknown_task_id_is_a_typed_error`.
- [ ] **Step 2–4:** Run (FAIL) → implement → PASS.
- [ ] **Step 5: Commit** `feat(ffi): task queue surface`.

### Task 12: Apple build script and Swift package (runs on the Mac)

**Files:** Create `scripts/build-apple.sh`, `apple/ScissorsCore/Package.swift`, `apple/ScissorsCore/Sources/ScissorsCore/` (generated `scissors_ffi.swift`, committed), `apple/ScissorsCore/Tests/ScissorsCoreTests/SmokeTests.swift`, `apple/README.md`; add `apple/ScissorsCore/*.xcframework` to `.gitignore`.

**Interfaces:**
- `scripts/build-apple.sh` (bash, `set -euo pipefail`): `rustup target add aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin`; `cargo build -p scissors-ffi --release` for each; generate Swift with `cargo run -p scissors-ffi --bin uniffi-bindgen generate --library target/aarch64-apple-darwin/release/libscissors_ffi.dylib --language swift --out-dir target/swift`; build `apple/ScissorsCore/ScissorsFFI.xcframework` with `xcodebuild -create-xcframework` from the three static libs + generated headers/modulemap; copy `scissors_ffi.swift` into `Sources/ScissorsCore/`.
- `Package.swift`: swift-tools-version 6.0; platforms `.iOS(.v18), .macOS(.v15)` (adjust if Xaví picks a different floor); targets `ScissorsFFI` (binaryTarget, path) and `ScissorsCore` (depends on it); `swiftLanguageModes: [.v6]`.
- The Linux part of this task (the implementer can verify): the script passes `bash -n` and `shellcheck` (install it if missing); `uniffi-bindgen generate --language swift` against the Linux `.so` produces a Swift file that is committed and whose public API names match Tasks 8–11 (grep test in `ffi/tests/run_python.sh`: `grep -q "func nextBatch(now: Int64)" target/swift/scissors_ffi.swift`, likewise `decide`, `reconcileContacts`, `startProcessing`).

- [ ] **Step 1:** Write the script, `Package.swift`, and `SmokeTests.swift` (XCTest or Swift Testing): open a session with in-memory Swift stores and 32 random bytes; `reconcileContacts` 12 contacts; `nextBatch` returns 10 cards; decide `Keep` on the first; reopen; card gone.
- [ ] **Step 2: Linux verification:** `bash -n scripts/build-apple.sh && shellcheck scripts/build-apple.sh`; the grep checks above — PASS.
- [ ] **Step 3: Commit** `build: Apple XCFramework script and ScissorsCore Swift package`.
- [ ] **Step 4: Mac verification (Xaví):** on the Mac run `scripts/build-apple.sh && cd apple/ScissorsCore && swift test` (macOS slice), then `xcodebuild test -scheme ScissorsCore -destination 'platform=iOS Simulator,name=iPhone 16'`. Expected: both pass. Paste failures back; fixes go in this task before the plan is complete.

---

## Self-review notes

- Spec coverage: §11.1 (T3–T4), §11.3 (T2), §11.4 (T3), §6.7 (T5–T7), §13 binding choice (T8), follow-ups' plan-2 and pre-durable-write items (T1–T7). Network clients, encryption, sync, notifications and the SwiftUI app are out of scope (plans 2b–9).
- Not in this plan from the follow-ups: scale work, mutuals rule, `mark_verified` scope (before plans 5/6); per-node undo generation and conflict versions (plan 4).

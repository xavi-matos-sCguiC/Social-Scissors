# Social-Scissors Plan 1: Core Domain Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the pure-logic Rust core of Social-Scissors: the graph model, link builders, signals, card kinds and labels, 10-card batches, the durable decision log, guards, task generation, the queue state machine with retries and Undo, and source reconciliation into verification cards.

**Architecture:** One library crate, `scissors-core`, with no networking, no platform APIs and no clock or randomness of its own. Time (`Timestamp`), randomness (a seeded `rand_chacha` RNG) and durable storage (the `LogStore` trait) are passed in, so every rule is deterministic under test. Later plans add encrypted storage, sync, importers, network clients and the iOS app around this crate through traits and an FFI layer.

**Tech Stack:** Rust (2021 edition, stable toolchain), `serde`/`serde_json`, `thiserror`, `rand` + `rand_chacha`, `strsim`, `sha2`. Dev only: `proptest`.

**Spec:** `Documentation/Social-Scissors-Design.md` (approved 2026-11-28). Sections are cited as §n.

## Global Constraints

- Repository root is `Social-Scissors/` (the parent of `Documentation/`). This plan creates `Social-Scissors/core/`. All paths below are relative to the repository root.
- The crate is named `scissors-core`, with the library imported as `scissors_core`.
- No `unsafe`. No I/O, networking, threads or system clock inside the crate. Every function that needs the time takes `now: Timestamp`.
- All graph data stays in memory. Durability only goes through the `LogStore` trait (§10.1 storage lands in plan 3).
- **A decision is durable before it is acknowledged:** `DecisionLog::append` returns `Ok` only after `LogStore::append_durable` returns `Ok` (§11.1).
- **Tasks have stable, deterministic IDs:** `TaskId = sha256(decision_id ‖ index)`, hex, first 16 bytes (§11.1).
- **Nothing destructive happens before Process queue** (§7). Task generation only creates `Pending` tasks.
- **User-facing strings are exact, copied from the spec.** They live only in `deck/labels.rs` and `tasks/wording.rs`.
- **Wording rules** (§6.8): never "linked here", always "only inside Social-Scissors"; copies kept before a delete or combine are "backups", described as "A backup is always kept for safety, so it can be restored." No "first" or "before".
- **Starting values** (the spec leaves exact numbers to the builder; these are the starting values, in `config.rs` as `pub const`):
  - `BATCH_SIZE = 10`, `VALUE_SLOTS = 6`, `CALIBRATION_SLOTS = 4`, `MIN_FRESH_IN_CALIBRATION = 2`
  - `CALIBRATION_COOLDOWN_DAYS = 30`
  - Value weights: verification 5, bot 4, merge 3, unclear 2, stale 1
  - `STALE_NO_INTERACTION_DAYS = 365`, `STALE_MAX_MUTUALS = 3`
  - `FRESH_INTERACTION_DAYS = 90`, `FRESH_MIN_NETWORKS = 3`, `FRESH_MIN_MUTUALS = 10`
  - `FREQUENCY_REASK_DAYS = 365`
  - Bot: `BOT_NEW_ACCOUNT_DAYS = 90`, `BOT_FOLLOW_RATIO = 20.0`, suspected when impersonation **or** at least 3 signals
  - Duplicates: `NAME_SIMILARITY = 0.90` (Jaro-Winkler), `DUP_MIN_SHARED_MUTUALS = 3`
  - `MASS_DISAPPEARANCE_MIN = 20` records from one source in one read
  - Retry: `RETRY_BASE_SECS = 60`, doubling, `RETRY_MAX_ATTEMPTS = 6` (about 63 minutes in total, §11.2), jitter ±20%
  - `BREAK_AFTER_MISTAKES = 2` per session

## Review Focus

These are the five inputs or failures the spec implies, or most likely to hurt a real user, that no ordinary happy-path test would cover. Each has a test pinned to the task that owns the code.

1. **Phone numbers written differently** ("+1 (555) 013-7781", "555-013-7781", "15550137781") must still match as duplicates, and a contact with no name must still be a valid card. Tested in Task 5 (`phones_match_across_formats`) and Task 6 (`nameless_contact_uses_number_as_title`).
2. **A tiny pool** (fewer than 10 cards, or only one kind) must produce a short batch without panicking, looping or repeating a card. Tested in Task 7 (`small_pool_yields_short_batch_without_repeats`).
3. **A record in two merge suggestions at once** must appear in neither other slot until both are resolved, one at a time. Tested in Task 7 (`record_in_two_suggestions_held_until_both_resolved`).
4. **Undo after some of a decision's tasks have already run** must cancel only the pending ones and turn the finished ones into restore tasks, never re-running or double-deleting. Tested in Task 11 (`undo_with_mixed_states_cancels_pending_and_restores_done`).
5. **A record that disappears while it's part of a pending merge or a pending cut** must not produce both an auto-verified cut and a verification card, and a mass disappearance exactly at the threshold must group. Tested in Task 12 (`disappearance_of_pending_cut_is_verified_not_carded`, `mass_disappearance_at_threshold_groups`).

---

## File Structure

```
core/
  Cargo.toml
  src/
    lib.rs              re-exports; module tree
    config.rs           every starting constant from Global Constraints
    time.rs             Timestamp, days helpers
    model.rs            ids, Source, AccountRef, Record, FrequencyAnswer, Channel
    graph.rs            Graph: records, nodes, record→node index, soft links, merges/splits
    links.rs            per-platform link builders with confidence
    signals/
      mod.rs
      freshness.rs      fresh / stale / unclear classification, answer aging
      bots.rs           bot + impersonation signals with plain-language reasons
      duplicates.rs     phone/email normalization, duplicate evidence, merge suggestions
    deck/
      mod.rs
      cards.rs          Card, CardKind, CardRef
      labels.rs         direction labels per card kind (exact copy)
      batch.rs          10-card composer, pair guard, calibration cooldown
    decisions/
      mod.rs
      types.rs          Action, MergeResolution, Decision
      log.rs            DecisionLog + LogStore trait + MemoryLogStore
    guards.rs           familiar-cut / bot-keep checks, mistake counter, break kind
    tasks/
      mod.rs
      types.rs          Task, TaskKind, TaskMode, TaskState, WaitReason, TaskError
      wording.rs        task labels (exact copy)
      generate.rs       decisions → tasks
      queue.rs          state machine, retries, preconditions, processing order, Undo
    integrity.rs        full-read reconciliation → auto actions + verification cards
    session.rs          Session facade used by the app layer (plan 2)
  tests/
    session_flow.rs     end-to-end: batch → decide → queue → process → undo
```

---

### Task 1: Crate scaffold, model and graph

**Files:**
- Create: `core/Cargo.toml`, `core/src/lib.rs`, `core/src/config.rs`, `core/src/time.rs`, `core/src/model.rs`, `core/src/graph.rs`
- Test: inline `#[cfg(test)] mod tests` in `graph.rs`

**Interfaces:**
- Produces:
  - `pub struct Timestamp(pub i64)` (Unix seconds), with `fn days_between(a: Timestamp, b: Timestamp) -> i64` and `fn plus_secs(self, s: i64) -> Timestamp`
  - `pub struct RecordId(pub String)`, `pub struct NodeId(pub String)`, `pub struct DeviceId(pub String)` (all `Clone, Eq, Hash, Ord, Serialize, Deserialize`)
  - `pub struct AccountRef { pub id: String, pub display: String, pub read_only: bool, pub also_in: String }`. `also_in` is copy such as "Also in Gmail and your Android devices".
  - `pub enum Network { Telegram, Bluesky, Mastodon, Discord, X, LinkedIn, Reddit, TikTok, Facebook, Instagram, Snapchat, WhatsApp }`, with `fn display(&self) -> &'static str`
  - `pub enum Source { Contacts(AccountRef), Network(Network) }`
  - `pub struct Record { pub id: RecordId, pub source: Source, pub native_id: String, pub handle: Option<String>, pub display_name: Option<String>, pub phones: Vec<String>, pub emails: Vec<String>, pub photo_hash: Option<u64>, pub default_avatar: bool, pub is_group: bool, pub account_created: Option<Timestamp>, pub following: Option<u32>, pub followers: Option<u32>, pub mutuals: u32, pub last_interaction: Option<Timestamp>, pub last_post: Option<Timestamp>, pub connected_since: Option<Timestamp>, pub edited_at: Option<Timestamp>, pub version: u64 }`
  - `pub enum FrequencyAnswer { ThisWeek, ThisMonth, FewTimesAYear, Rarely, Never }`
  - `pub enum Channel { Calls, Texts, WhatsApp, Telegram, Email, InPerson, SocialDms }`
  - `pub struct Answer { pub frequency: FrequencyAnswer, pub channels: Vec<Channel>, pub at: Timestamp }`
  - `pub struct SoftLink { pub records: Vec<RecordId>, pub at: Timestamp }`. This is first-class data (the future contacts view depends on it, §14).
  - `pub struct Node { pub id: NodeId, pub records: Vec<RecordId>, pub soft_links: Vec<SoftLink>, pub answer: Option<Answer> }`
  - `pub struct Graph`, with:
    - `fn insert_record(&mut self, r: Record) -> NodeId` (new single-record node)
    - `fn node_of(&self, r: &RecordId) -> Option<&NodeId>`
    - `fn merge(&mut self, nodes: &[NodeId]) -> NodeId` (union records; ID is the lowest input ID)
    - `fn split(&mut self, node: &NodeId) -> Vec<NodeId>` (one node per record)
    - `fn add_soft_link(&mut self, node: &NodeId, records: Vec<RecordId>, at: Timestamp)`
    - `fn remove_record(&mut self, r: &RecordId)` (drops empty nodes)
    - `fn record(&self, r: &RecordId) -> Option<&Record>`, `fn node(&self, n: &NodeId) -> Option<&Node>`, `fn records_of(&self, n: &NodeId) -> Vec<&Record>`

- [ ] **Step 1: Write the failing tests** in `core/src/graph.rs`

```rust
#[test] fn insert_creates_single_record_node() {
    let mut g = Graph::default(); let n = g.insert_record(rec("contacts:1"));
    assert_eq!(g.node(&n).unwrap().records, vec![RecordId("contacts:1".into())]);
    assert_eq!(g.node_of(&RecordId("contacts:1".into())), Some(&n));
}
#[test] fn merge_then_split_round_trips() {
    let mut g = Graph::default(); let a = g.insert_record(rec("a")); let b = g.insert_record(rec("b"));
    let m = g.merge(&[a.clone(), b.clone()]);
    assert_eq!(g.records_of(&m).len(), 2);
    let parts = g.split(&m); assert_eq!(parts.len(), 2);
    assert!(parts.iter().all(|p| g.records_of(p).len() == 1));
}
#[test] fn soft_link_is_stored_on_node() {
    let mut g = Graph::default(); let a = g.insert_record(rec("a")); let b = g.insert_record(rec("b"));
    let m = g.merge(&[a, b]);
    g.add_soft_link(&m, vec![RecordId("a".into()), RecordId("b".into())], Timestamp(100));
    assert_eq!(g.node(&m).unwrap().soft_links.len(), 1);
}
#[test] fn removing_last_record_drops_node() {
    let mut g = Graph::default(); let a = g.insert_record(rec("a"));
    g.remove_record(&RecordId("a".into())); assert!(g.node(&a).is_none());
}
```
(`rec(id)` is a test helper building a `Record` on `Source::Network(Network::Instagram)` with defaults.)

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core graph::`. Expected: compile errors (types not defined).
- [ ] **Step 3: Implement** `Cargo.toml` (deps listed in Tech Stack), `config.rs` (every constant from Global Constraints), `time.rs`, `model.rs` and `graph.rs` with the signatures above. `Graph` uses `BTreeMap`s, so iteration order is deterministic.
- [ ] **Step 4: Run to verify they pass.** Run: `cargo test -p scissors-core graph::`. Expected: 4 passed.
- [ ] **Step 5: Commit.** `git add core && git commit -m "core: scaffold crate, model and graph"`

---

### Task 2: Link builders

**Files:**
- Create: `core/src/links.rs`
- Test: inline tests in `links.rs`

**Interfaces:**
- Consumes: `Record`, `Network`, `Source` (Task 1)
- Produces:
  - `pub enum LinkConfidence { StableId, Handle, FindManually }`
  - `pub struct Link { pub url: String, pub confidence: LinkConfidence }`
  - `pub fn profile_link(r: &Record) -> Option<Link>`. Returns `None` for `Source::Contacts`.

**Rules** (§4): prefer a stable numeric ID, then a handle, then a search URL with `FindManually`.

| Network | Stable ID | Handle | Fallback |
|---|---|---|---|
| X | `https://x.com/i/user/{id}` | `https://x.com/{handle}` | search |
| Discord | `https://discord.com/users/{id}` | n/a | none |
| Telegram | `tg://user?id={id}` | `https://t.me/{handle}` | none |
| Instagram | n/a | `https://instagram.com/{handle}` | search |
| Facebook | `https://facebook.com/profile.php?id={id}` | `https://facebook.com/{handle}` | `https://facebook.com/search/people/?q={name}` |
| LinkedIn | n/a | `https://linkedin.com/in/{handle}` | search |
| Bluesky | `https://bsky.app/profile/{did}` | n/a | n/a |
| Mastodon | n/a | `https://{instance}/@{user}` (handle `user@instance`) | n/a |
| Reddit | n/a | `https://reddit.com/user/{handle}` | n/a |
| TikTok | n/a | `https://tiktok.com/@{handle}` | n/a |
| Snapchat | n/a | `https://snapchat.com/add/{handle}` | n/a |
| WhatsApp | `https://wa.me/{digits}` from the first phone | n/a | n/a |

A Discord server or subreddit (`is_group`) links to `https://discord.com/channels/{id}` or `https://reddit.com/r/{handle}`.

A `native_id` counts as a "stable ID" only if it is all digits, or for Bluesky starts with `did:`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn x_prefers_numeric_id() { let l = profile_link(&net(Network::X, "12345", Some("crypto_gains_4u"))).unwrap();
    assert_eq!(l.url, "https://x.com/i/user/12345"); assert_eq!(l.confidence, LinkConfidence::StableId); }
#[test] fn instagram_uses_handle() { let l = profile_link(&net(Network::Instagram, "", Some("danaw_photos"))).unwrap();
    assert_eq!(l.url, "https://instagram.com/danaw_photos"); assert_eq!(l.confidence, LinkConfidence::Handle); }
#[test] fn facebook_name_only_falls_back_to_search() { let mut r = net(Network::Facebook, "", None); r.display_name = Some("Dana Whitfield".into());
    let l = profile_link(&r).unwrap(); assert_eq!(l.url, "https://facebook.com/search/people/?q=Dana%20Whitfield");
    assert_eq!(l.confidence, LinkConfidence::FindManually); }
#[test] fn mastodon_splits_instance() { assert_eq!(profile_link(&net(Network::Mastodon, "", Some("ana@mastodon.social"))).unwrap().url, "https://mastodon.social/@ana"); }
#[test] fn contacts_have_no_profile_link() { assert!(profile_link(&contact("c1")).is_none()); }
#[test] fn whatsapp_strips_formatting() { let mut r = net(Network::WhatsApp, "", None); r.phones = vec!["+1 (555) 013-7781".into()];
    assert_eq!(profile_link(&r).unwrap().url, "https://wa.me/15550137781"); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core links::`. Expected: FAIL (`profile_link` not defined).
- [ ] **Step 3: Implement `profile_link`** following the table. Percent-encode the search query (spaces become `%20`).
- [ ] **Step 4: Run to verify they pass.** Expected: 6 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: per-platform link builders with confidence"`

---

### Task 3: Freshness signals (fresh / stale / unclear)

**Files:**
- Create: `core/src/signals/mod.rs`, `core/src/signals/freshness.rs`

**Interfaces:**
- Consumes: `Graph`, `Node`, `Answer`, constants
- Produces:
  - `pub enum Freshness { Fresh(FreshReason), Stale, Unclear }`
  - `pub enum FreshReason { RecentInteraction(Timestamp), ManyNetworks(usize), ManyMutuals(u32), Answered(FrequencyAnswer) }`
  - `pub fn freshness(g: &Graph, n: &NodeId, now: Timestamp) -> Freshness`
  - `pub fn needs_answer(g: &Graph, n: &NodeId, now: Timestamp) -> bool`. True when there is no interaction data on any record and the answer is missing or older than `FREQUENCY_REASK_DAYS`.
  - `pub fn familiar_reason_text(r: &FreshReason) -> String`. It returns `You contacted them on {Mon D}`, `They're on {n} of your networks`, `You have {n} people in common`, or `You said you contact them {this week|this month}`.

**Rules** (§8), checked in this order:
1. An answer of ThisWeek / ThisMonth that is fresh enough → Fresh. An answer of Rarely / Never → Stale. (An answer always wins over inference.)
2. Most recent `last_interaction` across the node's records within `FRESH_INTERACTION_DAYS` → Fresh.
3. Distinct networks ≥ `FRESH_MIN_NETWORKS`, or mutuals ≥ `FRESH_MIN_MUTUALS` → Fresh.
4. Any interaction data at all, with the latest older than `STALE_NO_INTERACTION_DAYS` and max mutuals ≤ `STALE_MAX_MUTUALS` → Stale.
5. A dormant account (`last_post` older than 365 days) with max mutuals ≤ `STALE_MAX_MUTUALS` → Stale.
6. Otherwise → Unclear.

A phone contact borrows interactions from network records in the same node. That falls out of taking the max across the node's records.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn answer_this_week_is_fresh_even_without_data() { assert!(matches!(freshness(&g_answer(FrequencyAnswer::ThisWeek, 10), &n(), T(20)), Freshness::Fresh(FreshReason::Answered(_)))); }
#[test] fn answer_never_beats_recent_interaction() { assert_eq!(freshness(&g_answer_and_interaction(FrequencyAnswer::Never, days_ago(5)), &n(), now()), Freshness::Stale); }
#[test] fn contact_borrows_telegram_interaction_through_merge() { assert!(matches!(freshness(&g_contact_merged_with_telegram(days_ago(10)), &n(), now()), Freshness::Fresh(FreshReason::RecentInteraction(_)))); }
#[test] fn no_data_is_unclear_and_needs_answer() { let g = g_contact_only(); assert_eq!(freshness(&g, &n(), now()), Freshness::Unclear); assert!(needs_answer(&g, &n(), now())); }
#[test] fn old_answer_is_reasked() { assert!(needs_answer(&g_answer(FrequencyAnswer::ThisMonth, days_ago(366).0), &n(), now())); }
#[test] fn three_hundred_sixty_six_days_silent_few_mutuals_is_stale() { assert_eq!(freshness(&g_interaction(days_ago(366), 2), &n(), now()), Freshness::Stale); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core signals::freshness`. Expected: FAIL.
- [ ] **Step 3: Implement** the rules in the order listed.
- [ ] **Step 4: Run to verify they pass.** Expected: 6 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: freshness classification and answer aging"`

---

### Task 4: Bot and impersonator signals

**Files:**
- Create: `core/src/signals/bots.rs`

**Interfaces:**
- Produces:
  - `pub enum BotSignal { NewAccount { days: i64 }, FollowRatio { following: u32, followers: u32 }, DefaultAvatar, NoMutuals, Impersonates { of: RecordId } }`
  - `pub struct BotAssessment { pub signals: Vec<BotSignal>, pub suspected: bool }`
  - `pub fn assess_bot(g: &Graph, r: &RecordId, now: Timestamp) -> BotAssessment`
  - `pub fn bot_reason_text(a: &BotAssessment, g: &Graph) -> String`. For example: "Bot signals: account 3 weeks old, 4,800 follows, 2 followers, default avatar." / "Possible impersonator: same name and photo as @ana.lucia, who you already follow. This account is 2 months old."

**Rules** (§9):
- `NewAccount` if the account is younger than `BOT_NEW_ACCOUNT_DAYS`.
- `FollowRatio` if following / max(followers, 1) ≥ `BOT_FOLLOW_RATIO`.
- `DefaultAvatar` if the record uses a default avatar.
- `NoMutuals` if mutuals == 0.
- `Impersonates` if another record in a **different** node has the same `photo_hash` and a name similarity ≥ `NAME_SIMILARITY`, and that other record's account is older.
- `suspected` = impersonation **or** at least 3 signals.
- Groups and `Source::Contacts` records are never assessed (they return an empty assessment).

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn three_signals_is_suspected() { let a = assess_bot(&g_bot(age_days(21), 4800, 2, true, 0), &rid("x:1"), now()); assert!(a.suspected); assert_eq!(a.signals.len(), 4); }
#[test] fn two_signals_is_not_suspected() { assert!(!assess_bot(&g_bot(age_days(21), 10, 50, true, 4), &rid("x:1"), now()).suspected); }
#[test] fn impersonation_alone_is_suspected() { assert!(assess_bot(&g_impersonator(), &rid("ig:fake"), now()).signals.iter().any(|s| matches!(s, BotSignal::Impersonates{..}))); }
#[test] fn older_original_is_not_flagged_as_impersonating_newer_copy() { assert!(!assess_bot(&g_impersonator(), &rid("ig:real"), now()).suspected); }
#[test] fn contacts_never_assessed() { assert!(assess_bot(&g_contact_only(), &rid("contacts:1"), now()).signals.is_empty()); }
#[test] fn reason_text_lists_signals() { let t = bot_reason_text(&assess_bot(&g_bot(age_days(21), 4800, 2, true, 0), &rid("x:1"), now()), &g);
    assert_eq!(t, "Bot signals: account 3 weeks old, 4,800 follows, 2 followers, default avatar, no mutuals."); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core signals::bots`. Expected: FAIL.
- [ ] **Step 3: Implement** `assess_bot` and `bot_reason_text`. Ages read "N days" under 14 days, "N weeks" under 9 weeks, otherwise "N months". Numbers use thousands separators.
- [ ] **Step 4: Run to verify they pass.** Expected: 6 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: bot and impersonation signals"`

---

### Task 5: Duplicate detection and merge suggestions

**Files:**
- Create: `core/src/signals/duplicates.rs`

**Interfaces:**
- Produces:
  - `pub fn normalize_phone(raw: &str, default_country: &str) -> Option<String>`. Returns digits-only E.164 without the `+`, using `default_country` (e.g. `"1"`) for national numbers.
  - `pub fn normalize_email(raw: &str) -> String` (trimmed, lowercased)
  - `pub enum DupEvidence { SamePhone, SameEmail, SamePhoto, SimilarName(f64), SharedMutuals(u32) }`
  - `pub struct MergeSuggestion { pub nodes: Vec<NodeId>, pub evidence: Vec<DupEvidence> }`. It holds two or more nodes. `nodes` is sorted, so the suggestion has a stable identity.
  - `pub fn find_merge_suggestions(g: &Graph, default_country: &str, dismissed: &BTreeSet<Vec<NodeId>>) -> Vec<MergeSuggestion>`
  - `pub fn evidence_text(s: &MergeSuggestion) -> String`. For example: "Same phone number on both accounts · same photo" / "Same mobile number in all three · same photo in two".

**Rules** (§6.3, §6.8):
- Nodes are linked when any of these holds:
  - a shared normalized phone
  - a shared email
  - the same photo **and** a name similarity ≥ `NAME_SIMILARITY`
  - a name similarity ≥ `NAME_SIMILARITY` **and** min(mutuals) ≥ `DUP_MIN_SHARED_MUTUALS`
- Linked nodes form connected components; each component of size ≥ 2 becomes one suggestion (this is how one person in three accounts becomes one card).
- Components listed in `dismissed` (the user said "Different people") are skipped.
- Groups are never suggested.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn phones_match_across_formats() {
    assert_eq!(normalize_phone("+1 (555) 013-7781", "1"), Some("15550137781".into()));
    assert_eq!(normalize_phone("555-013-7781", "1"), Some("15550137781".into()));
    assert_eq!(normalize_phone("15550137781", "1"), Some("15550137781".into()));
    assert_eq!(normalize_phone("ext. 12", "1"), None);
}
#[test] fn same_phone_in_two_accounts_suggests_merge() { let s = find_merge_suggestions(&g_two_accounts_same_phone(), "1", &Default::default()); assert_eq!(s.len(), 1); assert!(s[0].evidence.contains(&DupEvidence::SamePhone)); }
#[test] fn three_accounts_form_one_suggestion() { assert_eq!(find_merge_suggestions(&g_rosa_three_accounts(), "1", &Default::default())[0].nodes.len(), 3); }
#[test] fn similar_name_alone_is_not_enough() { assert!(find_merge_suggestions(&g_similar_names_no_mutuals(), "1", &Default::default()).is_empty()); }
#[test] fn dismissed_pair_is_not_resuggested() { let g = g_two_accounts_same_phone(); let s = find_merge_suggestions(&g, "1", &Default::default());
    let dismissed = [s[0].nodes.clone()].into_iter().collect(); assert!(find_merge_suggestions(&g, "1", &dismissed).is_empty()); }
#[test] fn groups_never_suggested() { assert!(find_merge_suggestions(&g_two_servers_same_name(), "1", &Default::default()).is_empty()); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core signals::duplicates`. Expected: FAIL.
- [ ] **Step 3: Implement** normalization (strip everything but digits and a leading `+`; numbers of 7 to 15 digits only), pairwise evidence over nodes using `strsim::jaro_winkler` on lowercased display names, and connected components with a union-find.
- [ ] **Step 4: Run to verify they pass.** Expected: 6 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: duplicate evidence and merge suggestions"`

---

### Task 6: Cards and direction labels

**Files:**
- Create: `core/src/deck/mod.rs`, `core/src/deck/cards.rs`, `core/src/deck/labels.rs`

**Interfaces:**
- Consumes: Tasks 1 to 5
- Produces:
  - `pub enum CardKind { Verification, Merge, Bot, Unclear, Stale, Fresh }`
  - `pub enum VerificationKind { Disappeared { decided_keep_at: Option<Timestamp> }, Reappeared, ConflictingEdit, MassDisappearance { source: Source, count: usize } }`
  - `pub enum Card { Node { node: NodeId, kind: CardKind }, Merge(MergeSuggestion), Verification { kind: VerificationKind, records: Vec<RecordId>, at: Timestamp } }`
  - `pub enum CardRef { Node(NodeId), Merge(Vec<NodeId>), Verification(String) }`. This is the stable key the decision log uses. A verification key is sha256 of the kind and its sorted records, as hex.
  - `pub fn card_ref(c: &Card) -> CardRef`
  - `pub fn classify_node(g: &Graph, n: &NodeId, now: Timestamp) -> CardKind`. A suspected bot → `Bot`. Otherwise the result of `freshness`: Unclear → `Unclear`, Stale → `Stale`, Fresh → `Fresh`.
  - `pub struct DirectionLabels { pub left: String, pub right: String, pub up: String, pub down: String, pub down_sub: String }`
  - `pub fn labels(c: &Card, g: &Graph) -> DirectionLabels`
  - `pub fn card_title(c: &Card, g: &Graph) -> String`. The display name, else the first handle, else the first phone or email as written.

**Exact copy** (§6.2):

| Card | Left | Right | Up | Down | Down subtitle |
|---|---|---|---|---|---|
| Person / account | `Cut` | `Keep` | `Later` | `Check in {network}` | `opens {network}, then resolve later` |
| Group | `Leave` | `Keep` | `Later` | `Check in {network}` | same |
| Merge | `Different people` | `Same person · merge` | `Later` | `Compare profiles` | `opens {A} and {B}, then resolve later`; if all are the same source: `opens both in {A}` (2) or `opens all in {A}` (3+) |
| Verification: Disappeared / Mass | `Let go` | `Restore` | `Later` | `Check in {source}` | `opens {source}, then resolve later` |
| Verification: Reappeared | `Cut again` | `Keep` | `Later` | `Check in {source}` | same |
| Verification: ConflictingEdit | `Separate` | `Keep both` | `Later` | `Compare` | `opens {source}, then resolve later` |

For ConflictingEdit, "Keep one" is offered as a secondary button by the app; the core represents it as `Action::KeepOneVersion(RecordId)` (Task 8).

`{network}` comes from `Network::display`. For contacts it is `Contacts`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn person_labels() { let l = labels(&node_card("ig:1"), &g()); assert_eq!((l.left.as_str(), l.right.as_str(), l.down.as_str(), l.down_sub.as_str()), ("Cut","Keep","Check in Instagram","opens Instagram, then resolve later")); }
#[test] fn group_left_is_leave() { assert_eq!(labels(&group_card(), &g()).left, "Leave"); }
#[test] fn merge_three_same_source_subtitle() { assert_eq!(labels(&merge_card_three_contacts(), &g()).down_sub, "opens all in Contacts, then resolve later"); }
#[test] fn disappeared_offers_restore() { let l = labels(&disappeared_card(), &g()); assert_eq!((l.left.as_str(), l.right.as_str()), ("Let go","Restore")); }
#[test] fn suspected_bot_classified_as_bot() { assert_eq!(classify_node(&g_bot_three_signals(), &nid("x:1"), now()), CardKind::Bot); }
#[test] fn nameless_contact_uses_number_as_title() { assert_eq!(card_title(&node_card("contacts:nameless"), &g_nameless()), "+1 (555) 010-4290"); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core deck::`. Expected: FAIL.
- [ ] **Step 3: Implement** `cards.rs` and `labels.rs`. All strings come from the table, word for word.
- [ ] **Step 4: Run to verify they pass.** Expected: 6 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: card kinds and direction labels"`

---

### Task 7: Batch composer

**Files:**
- Create: `core/src/deck/batch.rs`

**Interfaces:**
- Consumes: `Card`, `CardKind`, `CardRef`, constants
- Produces:
  - `pub struct CardPool { pub cards: Vec<Card> }`. These are all candidates; Task 13 builds the pool from the graph, signals, suggestions and pending verifications.
  - `pub struct CalibrationHistory { pub last_used: BTreeMap<NodeId, Timestamp> }`
  - `pub struct Batch { pub cards: Vec<Card> }`
  - `pub fn compose_batch(pool: &CardPool, history: &mut CalibrationHistory, rng: &mut rand_chacha::ChaCha8Rng, now: Timestamp) -> Batch`

**Algorithm** (§6.3). The tests don't fully determine it, so it is written out here:

```
1. held = every RecordId that belongs to any Merge card in the pool.
   Drop Node cards whose node contains a held record.
   Among Merge cards that share a record, keep only the one with the lowest CardRef.
   The others wait for a later batch.
2. value candidates = Verification + Bot + Merge + Unclear + Stale cards.
   Weights: Verification 5, Bot 4, Merge 3, Unclear 2, Stale 1.
   Pick up to VALUE_SLOTS cards by weighted sampling without replacement.
   A kind with no cards has no weight, so its share flows to the kinds that remain.
3. fresh candidates = Fresh Node cards whose node is not in history.last_used
   within CALIBRATION_COOLDOWN_DAYS.
   Take min(MIN_FRESH_IN_CALIBRATION, available) at random.
   Fill the rest of the CALIBRATION_SLOTS with Stale cards not already picked,
   then with more fresh cards, then leave the slots empty.
   Record now in history.last_used for every fresh card used.
4. If value slots are still empty, fill them from any remaining cards
   (the weights apply again).
5. Shuffle the result. Never repeat a CardRef. Length = min(BATCH_SIZE, distinct eligible cards).
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn full_pool_has_ten_with_at_least_two_fresh() { let b = compose_batch(&rich_pool(), &mut Default::default(), &mut rng(1), now());
    assert_eq!(b.cards.len(), 10); assert!(count_kind(&b, CardKind::Fresh) >= 2); }
#[test] fn verifications_dominate_when_plentiful() { let mut v = 0; for s in 0..200 { v += count_kind(&compose_batch(&pool_with(20,20,20,20,20,20), &mut Default::default(), &mut rng(s), now()), CardKind::Verification); }
    assert!(v as f64 / 200.0 > 1.5, "about 2 verifications per batch expected, got {}", v as f64 / 200.0); }
#[test] fn fresh_not_reused_within_cooldown() { let mut h = CalibrationHistory::default(); let p = pool_with_fresh(2);
    compose_batch(&p, &mut h, &mut rng(1), now()); let b = compose_batch(&p, &mut h, &mut rng(2), now().plus_secs(86_400));
    assert_eq!(count_kind(&b, CardKind::Fresh), 0); }
#[test] fn small_pool_yields_short_batch_without_repeats() { let b = compose_batch(&pool_with(0,0,0,1,1,1), &mut Default::default(), &mut rng(3), now());
    assert_eq!(b.cards.len(), 3); assert_eq!(unique_refs(&b), 3); }
#[test] fn empty_pool_yields_empty_batch() { assert!(compose_batch(&CardPool::default(), &mut Default::default(), &mut rng(4), now()).cards.is_empty()); }
#[test] fn record_in_two_suggestions_held_until_both_resolved() { let b = compose_batch(&pool_overlapping_merges(), &mut Default::default(), &mut rng(5), now());
    assert_eq!(count_kind(&b, CardKind::Merge), 1); assert!(!contains_node_card_for(&b, "contacts:shared")); }
#[test] fn same_seed_same_batch() { let p = rich_pool(); assert_eq!(compose_batch(&p, &mut Default::default(), &mut rng(9), now()).cards, compose_batch(&p, &mut Default::default(), &mut rng(9), now()).cards); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core deck::batch`. Expected: FAIL.
- [ ] **Step 3: Implement `compose_batch`** following the algorithm above. Use `rand::seq::SliceRandom` and `rand::distributions::WeightedIndex`.
- [ ] **Step 4: Run to verify they pass.** Expected: 7 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: 10-card batch composer with pair guard"`

---

### Task 8: Decisions and the durable decision log

**Files:**
- Create: `core/src/decisions/mod.rs`, `core/src/decisions/types.rs`, `core/src/decisions/log.rs`

**Interfaces:**
- Produces:
  - `pub struct DecisionId(pub String)`. A UUID-like string generated by the caller's RNG: `fn new_id(rng) -> DecisionId`.
  - `pub enum MergeResolution { PlatformLink, SoftLink, Combine { chosen: Vec<RecordId>, keep_in: AccountRef } }`. Any records not in `chosen` are soft-linked.
  - `pub enum Action`, with these variants:
    - `Keep { confirmed: bool }`
    - `Cut { confirmed: bool, report: bool, already_removed_on: Option<Network> }`
    - `Later`
    - `Check`
    - `SamePerson(MergeResolution)`
    - `DifferentPeople`
    - `Restore`
    - `LetGo`
    - `KeepOneVersion(RecordId)`
    - `KeepBoth`
    - `Separate`
    - `Answer(Answer)`
  - `pub struct Decision { pub id: DecisionId, pub card: CardRef, pub action: Action, pub at: Timestamp, pub device: DeviceId, pub undoes: Option<DecisionId> }`
  - `pub trait LogStore { fn append_durable(&mut self, bytes: &[u8]) -> Result<(), StoreError>; fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreError>; }`
  - `pub struct MemoryLogStore { pub entries: Vec<Vec<u8>>, pub fail_next: bool }`. This is the test double: `fail_next` makes the next append fail.
  - `pub struct DecisionLog<S: LogStore>`, with:
    - `fn open(store: S) -> Result<Self, LogError>` (replays `read_all`)
    - `fn append(&mut self, d: Decision) -> Result<(), LogError>`
    - `fn decisions(&self) -> &[Decision]`
    - `fn latest_for(&self, c: &CardRef) -> Option<&Decision>` (ignores decisions that have been undone)
  - `pub enum LogError { Store(StoreError), Corrupt { index: usize } }`

**Format:** one JSON object per entry (`serde_json::to_vec`).

`append` serializes the decision, calls `append_durable`, and only pushes to memory after `Ok`. On error, memory is unchanged.

`open` returns `Corrupt` for an entry that won't parse. It never silently skips one.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn append_then_reopen_replays() { let mut log = DecisionLog::open(MemoryLogStore::default()).unwrap(); log.append(dec("d1", keep())).unwrap();
    let store = log.into_store(); let log2 = DecisionLog::open(store).unwrap(); assert_eq!(log2.decisions().len(), 1); }
#[test] fn failed_store_write_is_not_acknowledged() { let mut s = MemoryLogStore::default(); s.fail_next = true; let mut log = DecisionLog::open(s).unwrap();
    assert!(log.append(dec("d1", keep())).is_err()); assert!(log.decisions().is_empty()); }
#[test] fn corrupt_entry_is_reported_not_skipped() { let s = MemoryLogStore { entries: vec![b"{not json".to_vec()], fail_next: false };
    assert!(matches!(DecisionLog::open(s), Err(LogError::Corrupt { index: 0 }))); }
#[test] fn latest_for_ignores_undone() { let mut log = DecisionLog::open(MemoryLogStore::default()).unwrap();
    log.append(dec_on("d1", "n1", cut())).unwrap(); log.append(undo_of("d2", "d1")).unwrap(); assert!(log.latest_for(&CardRef::Node(nid("n1"))).is_none()); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core decisions::`. Expected: FAIL.
- [ ] **Step 3: Implement** `types.rs` (all `Serialize, Deserialize, Clone, PartialEq`) and `log.rs`. Add `fn into_store(self) -> S` for tests.
- [ ] **Step 4: Run to verify they pass.** Expected: 4 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: durable append-only decision log"`

---

### Task 9: Guards and break suggestions

**Files:**
- Create: `core/src/guards.rs`

**Interfaces:**
- Consumes: `Card`, `CardKind`, `Action`, `freshness`, `bot_reason_text`
- Produces:
  - `pub enum Guard { CutFamiliar { title: String, reason: String }, KeepBot { title: String, reason: String } }`
  - `pub enum BreakKind { Calm, Playful }`
  - `pub fn guard_for(card: &Card, action: &Action, g: &Graph, now: Timestamp) -> Option<Guard>`. Returns `Some` only when the action is unconfirmed (`confirmed: false`) and is `Cut` on a `Fresh` card or `Keep` on a `Bot` card.
  - `pub struct GuardSession { mistakes: u8 }`, with `fn record_mistake(&mut self, g: &Guard) -> Option<BreakKind>` and `fn reset(&mut self)`

**Rules** (§6.4):
- On the second mistake in a session (`BREAK_AFTER_MISTAKES`), return the break kind based on the guard that caused it: `KeepBot` gives `Playful`, `CutFamiliar` gives `Calm`.
- "Keep going" calls `reset`.

**Exact copy** (returned by `fn guard_copy(g: &Guard) -> GuardCopy { title, body, confirm, mistake }`):
- **CutFamiliar:**
  - title `Cut {title}?`
  - body `{reason}. People you're in touch with usually stay.`
  - confirm `Yes, cut {first word of title}`
  - mistake `My mistake, don't cut`
- **KeepBot:**
  - title `Keep {title}?`
  - body `{reason} Keeping it leaves a likely fake account connected to you.`
  - confirm `Yes, keep it`
  - mistake `My mistake, don't keep`
- **`fn break_copy(k: BreakKind) -> (String, String)`:**
  - Calm: (`Time for a short break?`, `That's the second time a swipe almost cut someone you're in touch with. Pruning goes better with fresh eyes, and your progress is saved.`)
  - Playful: (`Your thumb is on autopilot`, `A bot nearly got waved through just now, and that's the second near-miss. Swiping this fast, even the fake accounts start looking friendly. Shake it out and come back sharp; your progress is saved.`)

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn cutting_fresh_is_guarded() { assert!(matches!(guard_for(&fresh_card(), &Action::Cut{confirmed:false,report:false,already_removed_on:None}, &g(), now()), Some(Guard::CutFamiliar{..}))); }
#[test] fn confirmed_cut_is_not_guarded() { assert!(guard_for(&fresh_card(), &Action::Cut{confirmed:true,report:false,already_removed_on:None}, &g(), now()).is_none()); }
#[test] fn keeping_bot_is_guarded() { assert!(matches!(guard_for(&bot_card(), &Action::Keep{confirmed:false}, &g(), now()), Some(Guard::KeepBot{..}))); }
#[test] fn second_mistake_breaks_with_kind_of_trigger() { let mut s = GuardSession::default();
    assert_eq!(s.record_mistake(&cut_familiar()), None); assert_eq!(s.record_mistake(&keep_bot()), Some(BreakKind::Playful)); }
#[test] fn reset_clears_count() { let mut s = GuardSession::default(); s.record_mistake(&cut_familiar()); s.reset(); assert_eq!(s.record_mistake(&cut_familiar()), None); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core guards::`. Expected: FAIL.
- [ ] **Step 3: Implement** the guard rules and copy functions exactly as specified.
- [ ] **Step 4: Run to verify they pass.** Expected: 5 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: swipe guards and break suggestions"`

---

### Task 10: Task generation

**Files:**
- Create: `core/src/tasks/mod.rs`, `core/src/tasks/types.rs`, `core/src/tasks/wording.rs`, `core/src/tasks/generate.rs`

**Interfaces:**
- Consumes: `Decision`, `Card`, `Graph`, `profile_link`, `assess_bot`
- Produces:
  - `pub struct TaskId(pub String)`, built by `fn task_id(d: &DecisionId, index: usize) -> TaskId` (sha256, as in Global Constraints)
  - `pub enum TaskMode { Background, NeedsUser }`
  - `pub enum LinkOutAction { Unfriend, Unfollow, RemoveConnection, RemoveFriend, LeaveServer, LeaveCommunity, BlockOrReport, Report, Refollow }`
  - `pub enum TaskKind`, with these variants:
    - `Backup { records: Vec<RecordId> }`
    - `DeleteContact { record: RecordId }`
    - `RestoreContact { record: RecordId }`
    - `CombineContacts { into: AccountRef, records: Vec<RecordId> }`
    - `PlatformLink { records: Vec<RecordId> }`
    - `SoftLink { records: Vec<RecordId> }`
    - `DeleteTelegramContact { record: RecordId }`
    - `ApiReport { record: RecordId, network: Network }`
    - `LinkOut { record: RecordId, network: Network, action: LinkOutAction, link: Option<Link> }`
    - `VerifyRemoval { record: RecordId, network: Network }`
    - `MarkKept { node: NodeId }`
    - `MarkSeparate { nodes: Vec<NodeId> }`
    - `SaveAnswer { node: NodeId }`
  - `pub enum TaskState` (fully defined in Task 11; generation only uses `Pending`)
  - `pub struct Task { pub id: TaskId, pub decision: DecisionId, pub kind: TaskKind, pub mode: TaskMode, pub state: TaskState }`
  - `pub fn tasks_for(d: &Decision, card: &Card, g: &Graph, now: Timestamp) -> Vec<Task>`
  - `pub fn task_label(t: &Task, g: &Graph) -> String` (exact copy, below)

**Mapping** (§6.5, §6.8, §7):
- **Keep on a node:** `MarkKept`. A contacts-only check that finds the contact gone is represented as a Disappeared verification card, so its restore comes from **Restore** below.
- **Cut on a node,** for each record:
  - Contacts: `DeleteContact` (Background). If the contacts account is `read_only`, `LinkOut` (NeedsUser) with `action: RemoveFriend`, labelled per the read-only rule.
  - Telegram: `DeleteTelegramContact` (Background).
  - Other networks: `LinkOut` (NeedsUser), with the action by network: Facebook → Unfriend; Instagram, X, Bluesky, Mastodon, TikTok → Unfollow; LinkedIn → RemoveConnection; Discord friend → RemoveFriend; Discord server → LeaveServer; subreddit → LeaveCommunity; Snapchat → RemoveFriend.
  - If the node is a suspected bot, the action is `BlockOrReport`.
  - `already_removed_on == Some(net)` replaces that network's link-out with `VerifyRemoval` (Background).
  - `report: true` adds `ApiReport` (Background) for Telegram, Bluesky and Mastodon, and `LinkOut{Report}` (NeedsUser) for the others.
- **SamePerson:**
  - `PlatformLink`: one `PlatformLink` task (Background).
  - `SoftLink`: one `SoftLink` task (Background).
  - `Combine{chosen, keep_in}`, in this order: `Backup{chosen}`, `CombineContacts{into: keep_in, records: chosen}`, one `DeleteContact` per chosen record not in `keep_in`, then a `SoftLink` task if any records were left out of `chosen`. All Background.
- **DifferentPeople:** `MarkSeparate`.
- **Restore:** `RestoreContact` per record.
- **LetGo** and **Later:** no tasks.
- **Check:** no tasks (the app opens the link directly).
- **Answer:** `SaveAnswer`.

**Exact labels** (`task_label`):
- `Delete from Contacts`
- `Restore to Contacts from backup`
- `Back up {n} originals`
- `Combine fields into {account}`
- `Delete copy from {account}`
- `Link {accounts} copy in Social-Scissors` (soft link with leftovers) / `Link all records in Social-Scissors`
- `Delete Telegram contact`
- `Report on {network}` (API or link-out)
- `Unfriend on Facebook`, `Unfollow on {network}`, `Remove connection on LinkedIn`, `Remove friend on {network}`, `Leave server in Discord`, `Leave community on Reddit`, `Block or report on {network}`
- `Verify removal on {network} at next sync`
- `Mark as kept`, `Mark as different people`, `Save how often you contact them`

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn cut_across_contacts_and_networks() { let t = tasks_for(&cut_dec(), &node_card("dana"), &g_dana(), now());
    let labels: Vec<_> = t.iter().map(|x| task_label(x, &g_dana())).collect();
    assert_eq!(labels, vec!["Delete from Contacts","Unfriend on Facebook","Remove connection on LinkedIn","Unfollow on Instagram"]);
    assert_eq!(t[0].mode, TaskMode::Background); assert!(t[1..].iter().all(|x| x.mode == TaskMode::NeedsUser)); }
#[test] fn already_removed_becomes_verify() { let t = tasks_for(&cut_already_removed(Network::X), &node_card("bot"), &g_bot(), now());
    assert!(t.iter().any(|x| matches!(x.kind, TaskKind::VerifyRemoval{..}))); assert!(!t.iter().any(|x| x.mode == TaskMode::NeedsUser)); }
#[test] fn cut_and_report_on_mastodon_is_background() { let t = tasks_for(&cut_report(), &node_card("masto_bot"), &g_masto_bot(), now());
    assert!(t.iter().any(|x| matches!(x.kind, TaskKind::ApiReport{network: Network::Mastodon, ..}) && x.mode == TaskMode::Background)); }
#[test] fn partial_combine_orders_backup_combine_delete_link() { let t = tasks_for(&combine_two_of_three(), &merge_card_rosa(), &g_rosa(), now());
    let k: Vec<_> = t.iter().map(|x| task_label(x, &g_rosa())).collect();
    assert_eq!(k, vec!["Back up 2 originals","Combine fields into iCloud","Delete copy from Google (personal)","Link Exchange (work) copy in Social-Scissors"]); }
#[test] fn read_only_contact_cut_needs_user() { assert_eq!(tasks_for(&cut_dec(), &node_card("ro"), &g_read_only(), now())[0].mode, TaskMode::NeedsUser); }
#[test] fn later_and_check_make_no_tasks() { assert!(tasks_for(&later_dec(), &node_card("dana"), &g_dana(), now()).is_empty());
    assert!(tasks_for(&check_dec(), &node_card("dana"), &g_dana(), now()).is_empty()); }
#[test] fn task_ids_are_deterministic() { assert_eq!(tasks_for(&cut_dec(), &node_card("dana"), &g_dana(), now())[0].id, tasks_for(&cut_dec(), &node_card("dana"), &g_dana(), now())[0].id); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core tasks::generate`. Expected: FAIL.
- [ ] **Step 3: Implement** `types.rs`, `wording.rs` and `generate.rs` per the mapping. Order tasks by record order within the node, contacts first.
- [ ] **Step 4: Run to verify they pass.** Expected: 7 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: decision-to-task generation with exact wording"`

---

### Task 11: Queue state machine, retries, preconditions and Undo

**Files:**
- Create: `core/src/tasks/queue.rs`

**Interfaces:**
- Consumes: `Task`, `TaskKind`, `TaskMode`, constants
- Produces:
  - `pub enum WaitReason { Connection, Sync, Permission, SignIn(Network), Device(String), User }`
  - `pub enum TaskState`, with these variants:
    - `Pending`
    - `Claimed { device: DeviceId }`
    - `Running { attempt: u8 }`
    - `Done`
    - `Waiting(WaitReason)`
    - `RetryAt { attempt: u8, at: Timestamp }`
    - `CouldntFinish { reason: String }`
    - `Cancelled`
    - `Opened`
    - `Skipped`
    - `SentUnconfirmed`
  - `pub enum TaskError { Offline, Transient, RateLimited { retry_after_secs: i64 }, AuthExpired(Network), Forbidden(Network), NotFound, UnknownOutcome, ChangedSinceDecision, PermissionDenied }`
  - `pub enum Precondition { Ok, AlreadyGone, Changed }`
  - `pub trait PreconditionCheck { fn check(&self, t: &Task) -> Precondition; }`. The app implements this by re-reading the record (§11.1).
  - `pub struct Queue { tasks: Vec<Task> }`, with:
    - `fn enqueue(&mut self, ts: Vec<Task>)`
    - `fn start_processing(&mut self, device: &DeviceId) -> ProcessingPlan`
    - `fn current_user_task(&self) -> Option<&Task>`
    - `fn claim_and_check(&mut self, id: &TaskId, device: &DeviceId, pc: &dyn PreconditionCheck) -> Result<ClaimOutcome, QueueError>`
    - `fn on_success(&mut self, id: &TaskId)`
    - `fn on_error(&mut self, id: &TaskId, e: TaskError, now: Timestamp, jitter: f64)` (`jitter` in [-0.2, 0.2])
    - `fn mark_opened(&mut self, id: &TaskId)`, `fn mark_done(&mut self, id: &TaskId)`, `fn mark_skipped(&mut self, id: &TaskId)`
    - `fn due_retries(&self, now: Timestamp) -> Vec<TaskId>`
    - `fn needs_attention(&self) -> Vec<&Task>` (the `CouldntFinish` tasks and the `Waiting(SignIn|Permission)` tasks, de-duplicated by reason)
    - `fn undo(&mut self, decision: &DecisionId, g: &Graph) -> Vec<Task>` (returns any new restore tasks)
    - `fn pending_count(&self) -> usize`
  - `pub struct ProcessingPlan { pub background: Vec<TaskId>, pub user_serial: Vec<TaskId> }`. All pending Background tasks can run in parallel; NeedsUser tasks run one at a time, oldest first.
  - `pub enum ClaimOutcome { Run, AlreadyDone, StoppedForVerification }`

**Transitions** (§11.1, §11.2):

| Error | New state |
|---|---|
| `Offline` | `Waiting(Connection)` |
| `Transient` | `RetryAt` with delay `RETRY_BASE_SECS * 2^(attempt-1) * (1+jitter)`; once attempt > `RETRY_MAX_ATTEMPTS`, `CouldntFinish{"Couldn't finish"}` |
| `RateLimited` | `RetryAt` at `now + retry_after_secs` (does not use up an attempt) |
| `AuthExpired(n)` | `Waiting(SignIn(n))` |
| `Forbidden(n)` | `CouldntFinish{"{network} no longer allows this"}` |
| `NotFound` on DeleteContact / LinkOut / DeleteTelegramContact | `Done` (already gone, so verified) |
| `UnknownOutcome` on `ApiReport` | `SentUnconfirmed` (never retried automatically) |
| `UnknownOutcome` otherwise | `Pending` (the next claim re-checks the precondition) |
| `ChangedSinceDecision` | `Cancelled`; the caller raises a ConflictingEdit verification card |
| `PermissionDenied` | `Waiting(Permission)` |

**Claims and preconditions:**
- `claim_and_check` sets `Claimed`, then runs the precondition check:
  - `AlreadyGone` → `Done`, returns `AlreadyDone`
  - `Changed` → `Cancelled`, returns `StoppedForVerification`
  - `Ok` → `Running{attempt+1}`, returns `Run`
- Claiming a task that is not `Pending`/`RetryAt`/`Waiting` returns `QueueError::NotClaimable`.

**Undo** (§11.5):
- Every task of that decision in `Pending`/`RetryAt`/`Waiting`/`Claimed` becomes `Cancelled`.
- Each `Done` `DeleteContact` produces a `RestoreContact` task.
- Each `Done` `LinkOut{Unfollow|Unfriend|RemoveConnection|RemoveFriend}` produces `LinkOut{Refollow}` (NeedsUser).
- Each `Done` `CombineContacts` produces `RestoreContact` for every original.
- Tasks that are `Running` are left alone and reported back, so the caller retries the undo after they settle.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn processing_plan_splits_background_and_user() { let mut q = queue_with_dana_cut(); let p = q.start_processing(&dev());
    assert_eq!(p.background.len(), 1); assert_eq!(p.user_serial.len(), 3); assert_eq!(q.current_user_task().unwrap().id, p.user_serial[0]); }
#[test] fn transient_backs_off_then_gives_up() { let mut q = one_task(); let id = first(&q); let mut t = Timestamp(0);
    for a in 1..=6 { claim(&mut q, &id); q.on_error(&id, TaskError::Transient, t, 0.0);
        if let TaskState::RetryAt{at,..} = state(&q,&id) { assert_eq!(at.0 - t.0, 60 * 2i64.pow(a-1)); t = at; } else { panic!() } }
    claim(&mut q, &id); q.on_error(&id, TaskError::Transient, t, 0.0); assert!(matches!(state(&q,&id), TaskState::CouldntFinish{..})); }
#[test] fn rate_limit_does_not_consume_attempt() { let mut q = one_task(); let id = first(&q); claim(&mut q,&id);
    q.on_error(&id, TaskError::RateLimited{retry_after_secs: 30}, Timestamp(0), 0.0);
    assert!(matches!(state(&q,&id), TaskState::RetryAt{attempt: 0, at: Timestamp(30)})); }
#[test] fn not_found_on_delete_counts_as_done() { let mut q = one_delete(); let id = first(&q); claim(&mut q,&id); q.on_error(&id, TaskError::NotFound, now(), 0.0); assert_eq!(state(&q,&id), TaskState::Done); }
#[test] fn unknown_outcome_on_report_never_retries() { let mut q = one_api_report(); let id = first(&q); claim(&mut q,&id);
    q.on_error(&id, TaskError::UnknownOutcome, now(), 0.0); assert_eq!(state(&q,&id), TaskState::SentUnconfirmed); assert!(q.due_retries(Timestamp(i64::MAX)).is_empty()); }
#[test] fn precondition_already_gone_short_circuits() { let mut q = one_delete(); let id = first(&q);
    assert_eq!(q.claim_and_check(&id, &dev(), &Always(Precondition::AlreadyGone)).unwrap(), ClaimOutcome::AlreadyDone); }
#[test] fn precondition_changed_stops_for_verification() { let mut q = one_delete(); let id = first(&q);
    assert_eq!(q.claim_and_check(&id, &dev(), &Always(Precondition::Changed)).unwrap(), ClaimOutcome::StoppedForVerification); assert_eq!(state(&q,&id), TaskState::Cancelled); }
#[test] fn double_claim_rejected() { let mut q = one_delete(); let id = first(&q); claim(&mut q,&id); assert!(q.claim_and_check(&id, &dev(), &Always(Precondition::Ok)).is_err()); }
#[test] fn undo_with_mixed_states_cancels_pending_and_restores_done() { let mut q = queue_with_dana_cut();
    let ids = all_ids(&q); succeed(&mut q, &ids[0]); q.mark_opened(&ids[1]);
    let new = q.undo(&dana_decision(), &g_dana());
    assert!(new.iter().any(|t| matches!(t.kind, TaskKind::RestoreContact{..})));
    assert_eq!(state(&q,&ids[1]), TaskState::Cancelled); assert_eq!(state(&q,&ids[2]), TaskState::Cancelled);
    assert_eq!(state(&q,&ids[0]), TaskState::Done); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core tasks::queue`. Expected: FAIL.
- [ ] **Step 3: Implement `Queue`** with the transition table and undo rules. `current_user_task` returns the oldest NeedsUser task that is `Pending` or `Opened`.
- [ ] **Step 4: Run to verify they pass.** Expected: 9 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: queue state machine, retries, preconditions, undo"`

---

### Task 12: Source reconciliation and verification cards

**Files:**
- Create: `core/src/integrity.rs`

**Interfaces:**
- Consumes: `Graph`, `Record`, `DecisionLog` (read-only via `latest_for`), `Card::Verification`, `Queue` (to see pending cuts)
- Produces:
  - `pub struct Reconciliation`, with these fields:
    - `pub added: Vec<Record>`
    - `pub updated: Vec<(Record, Record)>` (old, new)
    - `pub verified_cuts: Vec<RecordId>`
    - `pub cards: Vec<Card>`
    - `pub os_joined: Vec<Vec<RecordId>>`
  - `pub fn reconcile(source: &Source, known: &[&Record], fresh: &[Record], decided: &dyn Fn(&RecordId) -> Option<Action>, pending_cut: &dyn Fn(&RecordId) -> bool, now: Timestamp) -> Reconciliation`

**Rules** (§6.7, §10.4):
- **New ID** → `added`.
- **Same ID with a different `version`** → `updated`. The outside edit wins.
- **Missing ID:**
  - If the latest decision was Cut, or a cut is pending → `verified_cuts`, with no card.
  - Otherwise → `Card::Verification{Disappeared{decided_keep_at}}`. `decided_keep_at` is `Some` when the latest decision was Keep.
- **Mass disappearance:** if at least `MASS_DISAPPEARANCE_MIN` records are missing that would otherwise each become a Disappeared card, emit one `MassDisappearance{source, count}` card holding all of them instead.
- **Reappeared:** a fresh record whose ID was previously cut (the latest decision is Cut and its tasks are done) → `Card::Verification{Reappeared}`.
- **ConflictingEdit:** a record that belongs to a combined node (the caller indicates this via `decided` returning `SamePerson(Combine)`), whose fresh version changed a field the combine wrote → `Card::Verification{ConflictingEdit}`.
- **`os_joined`:** for Android, the caller passes the raw-contact aggregation in the fresh records' `native_id` prefix `agg:{id}/`. Records sharing an aggregate become a join, which counts as merge evidence.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn new_and_edited_records_are_absorbed() { let r = reconcile(&src(), &known(&["a@1","b@1"]), &fresh(&["a@2","b@1","c@1"]), &none, &no_pending, now());
    assert_eq!(r.added.len(), 1); assert_eq!(r.updated.len(), 1); assert!(r.cards.is_empty()); }
#[test] fn undecided_disappearance_is_carded() { let r = reconcile(&src(), &known(&["a@1","b@1"]), &fresh(&["a@1"]), &none, &no_pending, now());
    assert!(matches!(r.cards[0], Card::Verification{kind: VerificationKind::Disappeared{decided_keep_at: None}, ..})); }
#[test] fn kept_then_gone_mentions_keep() { let r = reconcile(&src(), &known(&["a@1"]), &fresh(&[]), &kept_at(Timestamp(50)), &no_pending, now());
    assert!(matches!(r.cards[0], Card::Verification{kind: VerificationKind::Disappeared{decided_keep_at: Some(Timestamp(50))}, ..})); }
#[test] fn disappearance_of_pending_cut_is_verified_not_carded() { let r = reconcile(&src(), &known(&["a@1"]), &fresh(&[]), &none, &pending_for("a"), now());
    assert_eq!(r.verified_cuts, vec![rid("a")]); assert!(r.cards.is_empty()); }
#[test] fn mass_disappearance_at_threshold_groups() { let r = reconcile(&src(), &known_n(20), &fresh(&[]), &none, &no_pending, now());
    assert_eq!(r.cards.len(), 1); assert!(matches!(r.cards[0], Card::Verification{kind: VerificationKind::MassDisappearance{count: 20, ..}, ..})); }
#[test] fn nineteen_missing_are_individual() { assert_eq!(reconcile(&src(), &known_n(19), &fresh(&[]), &none, &no_pending, now()).cards.len(), 19); }
#[test] fn cut_record_reappearing_is_carded() { let r = reconcile(&src(), &known(&[]), &fresh(&["a@1"]), &cut_done("a"), &no_pending, now());
    assert!(matches!(r.cards[0], Card::Verification{kind: VerificationKind::Reappeared, ..})); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core integrity::`. Expected: FAIL.
- [ ] **Step 3: Implement `reconcile`** per the rules. Every disappearance produces either a verified cut or a card, never nothing (§6.7).
- [ ] **Step 4: Run to verify they pass.** Expected: 7 passed.
- [ ] **Step 5: Commit.** `git commit -am "core: source reconciliation into verification cards"`

---

### Task 13: Session facade and end-to-end flow

**Files:**
- Create: `core/src/session.rs`, `core/tests/session_flow.rs`
- Modify: `core/src/lib.rs` (export `Session`)

**Interfaces:**
- Consumes: everything above
- Produces (the surface plan 2 binds to iOS):
  - `pub struct Session<S: LogStore>`, with:
    - `fn new(graph: Graph, log: DecisionLog<S>, device: DeviceId, seed: u64, default_country: String) -> Self`
    - `fn next_batch(&mut self, now: Timestamp) -> Batch` (builds the pool from the graph, signals, suggestions and stored verification cards, then calls `compose_batch`)
    - `fn labels(&self, c: &Card) -> DirectionLabels`
    - `fn decide(&mut self, c: &Card, a: Action, now: Timestamp) -> Result<DecideOutcome, SessionError>`
    - `fn mistake(&mut self, g: &Guard) -> Option<BreakKind>`, `fn keep_going(&mut self)`
    - `fn undo_last(&mut self, now: Timestamp) -> Result<(), SessionError>`
    - `fn queue(&mut self) -> &mut Queue`
    - `fn absorb(&mut self, r: Reconciliation)` (applies adds and updates to the graph, stores the cards for the next pool, and marks verified cuts as `Done`)
  - `pub enum DecideOutcome { Recorded { tasks: usize }, NeedsConfirmation(Guard), NeedsAnswerFirst }`

**Behavior:**
- `decide` steps, in this order:
  1. If the card is Unclear with no answer, and the action is not `Later` or `Answer`, return `NeedsAnswerFirst`. The card shakes (§6.6).
  2. Run `guard_for`. If it returns a guard, return `NeedsConfirmation` with no log write.
  3. Append to the log. This must succeed before anything else.
  4. Apply graph effects: merge on SamePerson, `add_soft_link` for a SoftLink or for the records left out of a combine, split on DifferentPeople, set the node's answer on Answer.
  5. Enqueue `tasks_for`.
- `Later` and `Check` put the card back into the pool marked as returning ("Back from earlier", §6.3).
- `undo_last` appends a decision with `undoes = Some(last)`, reverses the graph effects, and calls `Queue::undo`.

- [ ] **Step 1: Write the failing end-to-end tests** in `core/tests/session_flow.rs`

```rust
#[test] fn batch_decide_process_undo() {
    let mut s = demo_session(); let b = s.next_batch(now()); assert_eq!(b.cards.len(), 10);
    let target = b.cards.iter().find(|c| kind(c) == CardKind::Stale).unwrap().clone();
    assert!(matches!(s.decide(&target, cut(), now()).unwrap(), DecideOutcome::Recorded{..}));
    assert!(s.queue().pending_count() > 0);
    s.undo_last(now()).unwrap(); assert_eq!(s.queue().pending_count(), 0);
}
#[test] fn guard_blocks_until_confirmed() { let mut s = demo_session(); let fresh = fresh_card(&mut s);
    assert!(matches!(s.decide(&fresh, cut(), now()).unwrap(), DecideOutcome::NeedsConfirmation(_)));
    assert!(matches!(s.decide(&fresh, cut_confirmed(), now()).unwrap(), DecideOutcome::Recorded{..})); }
#[test] fn unclear_requires_answer_first() { let mut s = demo_session(); let u = unclear_card(&mut s);
    assert!(matches!(s.decide(&u, keep(), now()).unwrap(), DecideOutcome::NeedsAnswerFirst));
    s.decide(&u, answer(FrequencyAnswer::Rarely), now()).unwrap(); assert!(matches!(s.decide(&u, keep(), now()).unwrap(), DecideOutcome::Recorded{..})); }
#[test] fn store_failure_records_nothing() { let mut s = demo_session_failing_store(); let c = any_card(&mut s);
    assert!(s.decide(&c, keep_confirmed(), now()).is_err()); assert_eq!(s.queue().pending_count(), 0); }
#[test] fn soft_link_is_persisted_in_graph() { let mut s = demo_session(); let m = merge_card(&mut s);
    s.decide(&m, Action::SamePerson(MergeResolution::SoftLink), now()).unwrap(); assert_eq!(soft_links_of(&s, &m), 1); }
```

- [ ] **Step 2: Run to verify they fail.** Run: `cargo test -p scissors-core --test session_flow`. Expected: FAIL.
- [ ] **Step 3: Implement `Session`** per the behavior above. The demo graph helpers live in `core/tests/common/mod.rs` and build the mockup's sample people.
- [ ] **Step 4: Run the full suite.** Run: `cargo test -p scissors-core && cargo clippy -p scissors-core -- -D warnings`. Expected: all tests pass, no clippy warnings.
- [ ] **Step 5: Commit.** `git add core && git commit -m "core: session facade and end-to-end flow"`

---

## Not in this plan (covered by later plans)

- **Plan 2** (the iOS contacts app): UniFFI bindings, the SwiftUI deck, the CNContactStore adapter (implements `PreconditionCheck` and full reads for `reconcile`), the cross-account merge sheet, and local notifications.
- **Plan 3:** the encrypted on-device `LogStore`, the backup store and keys.
- **Plan 4:** sync, version vectors, conflict resolution (§10.3), pairing and recovery.
- **Plan 5:** archive importers.
- **Plan 6:** network clients, API reports and the sign-in relay.
- **Plans 7 to 9:** notifications on other platforms, the other platforms' interfaces, and the setup workflow (which needs its own design session first).

# Plan 2b: node ids and time (design notes)

Author: Xaví

Status: design discussion of 2026-12-08 to 2026-12-10. These are not yet a plan. They become the requirements section of the plan 2b-core doc and the design-doc changes listed at the end. They answer the first blocking item in `plan-2a-follow-ups.md`: node ids must never be reused.

## Rulings so far (Xaví)

- Node ids come from a counter, and reconciliation feeds into the id where possible. If needed, change the specs and tests across the project.
- Device time can't be trusted on its own. Store UTC as the reference, keep the user's time zone alongside it, and correct the device clock against a quick network time check.
- The log must not grow forever. Keep only what is realistically necessary.
- **Retention horizon: 30 days by default.** A device that goes stale past the horizon must go through verification and collision handling.
- The user can **see** the horizon (Settings, from plan 2b). A log viewer is a later feature; add it to the follow-ups doc.
- Platforms hand over raw clock readings, and a single Rust struct does the conversion, so every platform uses the same algorithm. The struct carries a `skewed` flag.
- Verify the log in a background task. The verification is itself written to the log, and synced devices apply it, along with any time correction it carries, to their local session.

## Review still to do

Check every use of `NodeId` (graph, decision log, tasks and queue, `CardRef` in the deck, snapshot, FFI views) against three questions:

- Is it persisted?
- Does it cross the FFI?
- Will it cross devices in plan 4?

Today ids are `n{:010}`, minted from `Graph::next_node` (`core/src/graph.rs:26`) and restored from the snapshot.

## Proposed design (not yet ruled)

### Id kinds

The id is a typed Rust enum serialized as a string. Its format is a stable contract with a golden test.

| Prefix | Kind | Id comes from | Same on every device? |
|---|---|---|---|
| `b-` | birth | hash of record id, generation and epoch | yes |
| `m-` | merge | hash of parent ids, generation and epoch | yes |
| `r-` | conflict resolution | hash of the sorted parent set and epoch | yes |
| `n-` | split, or a node with no natural parents | logical clock and replica | no, but unique |

- **Why derived ids:** the most common race is two devices each creating a node for the same iCloud contact. With derived ids they agree, so the first sync doesn't produce a conflict for every contact.
- **Retired ids:** an id is never reused. Retired ids keep a forward pointer to the node that replaced them. A stale decision that names one is either redirected or raised as a verification card.
- **Hashes:** SHA-256 truncated to 128 bits.
- **Ordering:** the logical (Lamport) clock on log entries orders events. A node stores the clock value it was born at alongside it, not inside the id. Only `n-` ids sort by time.
- **Membership check:** a logged decision also carries the record ids it expected the node to hold. If they don't match on replay, raise a verification card instead of acting.
- **Replica id:** a new one on every install, restore or recovery, using entropy bytes from the app. Never trust a replica id from a restored snapshot.
- **Never going backwards:** the high-water marks of the counter and the clock must be durable in the log before any id escapes. This follows §11.1.

### Compaction and collisions

- **Snapshot plus tail:** the snapshot is the state and the log is only the tail. An entry is dropped once every replica has synced past it (the stable checkpoint).
- **Past the horizon:** a device that comes back after more than 30 days doesn't replay its tail. It does a full resync. Its offline decisions come back as verification cards, and the nodes it created go through the collision check.
- **Generations:** each record's generation is kept in the snapshot, about 8 bytes per record. It is pruned only past the horizon, once every replica has passed the checkpoint.
- **Epoch:** the epoch goes up at each coordinated compaction and is mixed into every derived-id hash. This stops reuse after anything is forgotten.

### Time

```rust
/// What each platform reads and hands over as-is. No arithmetic on the platform side.
#[derive(uniffi::Record)]
pub struct ClockReading {
    pub device_utc_ms: i64,
    pub tz_id: String,                        // IANA id, e.g. "America/New_York"
    pub tz_offset_s: i32,                     // the UTC offset at that moment, daylight saving included
    pub network_offset_ms: Option<i64>,       // trusted time minus device time
    pub network_checked_utc_ms: Option<i64>,  // when that offset was measured
}

/// The timestamp the core stores, logs and returns. Built only by `Stamp::from_reading`.
#[derive(uniffi::Record, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stamp {
    pub utc_ms: i64,          // corrected UTC
    pub device_utc_ms: i64,   // the raw device reading, kept for forensics
    pub tz_id: String,
    pub tz_offset_s: i32,
    pub source: TimeSource,
    pub skewed: bool,
}

#[derive(uniffi::Enum, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TimeSource { Network, Device }
```

How `Stamp::from_reading(reading, previous)` behaves:

- **Trusted correction:** if the network offset was measured within 24 hours, `utc_ms` is the device time plus the offset and the source is `Network`. Otherwise it uses the raw device time and the source is `Device`.
- **Skewed:** set when the correction is over 2 minutes, or when the result is earlier than the previous entry's time. The log order is kept; entries are never re-sorted by time.
- **Placeholders:** the 24-hour and 2-minute thresholds are placeholders and still need a ruling.
- **No I/O in the core:** the app fetches network time. The core does no I/O.
- **Verification pass:** `LogVerification` is a pure core function that the app calls from a background task. It returns the range checked, the skewed entries, the collisions found and the correction used. The result is appended to the log, and other replicas apply it.

## Open questions

- Can the user **change** the horizon, or only see it?
- Which trusted time source: Apple's time server or an HTTPS `Date` header? §3 needs a line about this network request.
- The values of the trust window and the skew tolerance.
- How compaction is triggered, and when.

## Design-doc sections to change

- §3: the network time check.
- §5: id kinds, generations, epoch, `Stamp`.
- §10.1 and §10.2: snapshot plus tail, the stable checkpoint, the 30-day horizon, full resync.
- §10.7: replica ids on install and restore, and the epoch.
- §11.1: high-water marks before any id escapes.
- §11.4: recovery from the snapshot plus the tail.

## Next step

Write the plan 2b-core doc. The `NodeId` review becomes its first section, followed by tests for `Stamp` and the id kinds, which Xaví writes first, test-first. The other four blocking tasks come after.

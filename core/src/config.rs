//! Tunable constants for the core domain.

pub const BATCH_SIZE: usize = 10;
pub const VALUE_SLOTS: usize = 6;
pub const CALIBRATION_SLOTS: usize = 4;
pub const MIN_FRESH_IN_CALIBRATION: usize = 2;
pub const CALIBRATION_COOLDOWN_DAYS: i64 = 30;

pub const WEIGHT_VERIFICATION: u32 = 5;
pub const WEIGHT_BOT: u32 = 4;
pub const WEIGHT_MERGE: u32 = 3;
pub const WEIGHT_UNCLEAR: u32 = 2;
pub const WEIGHT_STALE: u32 = 1;

pub const STALE_NO_INTERACTION_DAYS: i64 = 365;
pub const STALE_MAX_MUTUALS: u32 = 3;
pub const FRESH_INTERACTION_DAYS: i64 = 90;
pub const FRESH_MIN_NETWORKS: usize = 3;
pub const FRESH_MIN_MUTUALS: u32 = 10;
pub const FREQUENCY_REASK_DAYS: i64 = 365;

pub const BOT_NEW_ACCOUNT_DAYS: i64 = 90;
pub const BOT_FOLLOW_RATIO: f64 = 20.0;
pub const BOT_MIN_SIGNALS: usize = 3;

pub const NAME_SIMILARITY: f64 = 0.90;
pub const DUP_MIN_SHARED_MUTUALS: u32 = 3;
pub const MASS_DISAPPEARANCE_MIN: usize = 20;
/// A full read that would make at least this fraction of a source's known
/// records disappear unexpectedly, and at least `SUSPECT_DROP_MIN` of them,
/// is not trusted (permission revoked, account signed out, a sync still
/// filling in): it is taken in as a limited read and reported as
/// `suspect_drop`. A read that keeps none of a source's records and loses
/// any unexpectedly is suspect whatever the count.
pub const SUSPECT_DROP_FRACTION: f64 = 0.5;
pub const SUSPECT_DROP_MIN: usize = 20;
/// Most nodes one merge suggestion may hold. Larger linked groups (often a
/// shared switchboard number or a chain of reused emails) are offered as
/// their strongest separate pairs instead.
pub const MAX_MERGE_GROUP: usize = 4;

pub const RETRY_BASE_SECS: i64 = 60;
pub const RETRY_MAX_ATTEMPTS: u32 = 6;
pub const RETRY_JITTER: f64 = 0.2;

pub const BREAK_AFTER_MISTAKES: u32 = 2;
pub const DORMANT_DAYS: i64 = 365;

//! Every swipe becomes a Decision, durably logged before it is acknowledged.

pub mod log;
pub mod types;

pub use log::{DecisionLog, LogError, LogStore, MemoryLogStore, StoreError};
pub use types::{Action, Decision, DecisionId, MergeResolution};

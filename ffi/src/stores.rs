//! Storage callbacks the app implements (Swift in the app, Python in the
//! smoke tests), and the adapter that lets the core's decision log use one.

use std::sync::Arc;

use scissors_core::decisions::{LogStore, StoreError};

use crate::errors::StoreFailure;

/// The append-only decision log, kept by the app.
///
/// The session calls these methods while it holds its internal lock, so an
/// implementation must not call back into `ScissorsSession`: that deadlocks.
#[uniffi::export(with_foreign)]
pub trait LogStoreCallback: Send + Sync {
    /// Appends one entry and returns only once it is durable (§11.1): the
    /// entry is written and fsynced before this returns. Each entry must be
    /// atomic: after a crash or power loss it is either whole or absent
    /// (for example a length-prefixed, checksummed frame whose partial
    /// remains `read_all` leaves out). Entries are returned by `read_all`
    /// exactly as given, one per call.
    fn append_durable(&self, bytes: Vec<u8>) -> Result<(), StoreFailure>;
    /// Every entry, oldest first.
    fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreFailure>;
    /// Removes the last entry durably. The session calls this only while
    /// opening, when the last entry is torn (unreadable: an append a crash
    /// cut short, never acknowledged). Afterwards the store must hold
    /// exactly the entries before it, so the next `append_durable` is not
    /// stored after the torn bytes.
    fn discard_last(&self) -> Result<(), StoreFailure>;
}

/// The single session snapshot, kept by the app.
///
/// The session calls these methods while it holds its internal lock, so an
/// implementation must not call back into `ScissorsSession`: that deadlocks.
#[uniffi::export(with_foreign)]
pub trait SnapshotStoreCallback: Send + Sync {
    /// The stored snapshot, or `None` on first launch.
    fn read(&self) -> Result<Option<Vec<u8>>, StoreFailure>;
    /// Replaces the snapshot atomically: a crash leaves the old or the new
    /// one whole, never a mix.
    fn write_atomic(&self, bytes: Vec<u8>) -> Result<(), StoreFailure>;
}

/// Adapts the app's [`LogStoreCallback`] to the core's [`LogStore`].
pub(crate) struct CallbackLog(pub(crate) Arc<dyn LogStoreCallback>);

impl LogStore for CallbackLog {
    fn append_durable(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        self.0
            .append_durable(bytes.to_vec())
            .map_err(|e| StoreError::Write(e.to_string()))
    }

    fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreError> {
        self.0
            .read_all()
            .map_err(|e| StoreError::Read(e.to_string()))
    }

    fn discard_last(&mut self) -> Result<(), StoreError> {
        self.0
            .discard_last()
            .map_err(|e| StoreError::Write(e.to_string()))
    }
}

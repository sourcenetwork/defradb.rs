//! A test's view cache replacement as its own retried transaction.

use datastore::BasicTxn;
use std::sync::atomic::{AtomicU64, Ordering};
use storage::corekv::{RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryTxn};
use views::replace_cache_rows;

/// Each attempt builds in a generation of its own, as a refresh allocates one.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1 << 40);

/// One view cache replacement as its own retried transaction, fenced to the
/// root, definition and refresh generation it was prepared for.
pub(super) struct ReplaceViewCache {
    pub generation: u64,
    pub collection_id: u32,
    pub version_id: String,
    pub rows: Vec<Vec<u8>>,
    pub crdts: storage::Crdts,
}

impl RetryAttemptFn for ReplaceViewCache {
    fn run<'attempt>(
        &'attempt mut self,
        retry: &'attempt mut dyn RetryTxn,
    ) -> RetryAttemptFuture<'attempt> {
        Box::pin(async move {
            let retry_io_error = |error| crate::error::retry_io_error(crate::Error::from(error));
            let io = retry.begin_attempt_io()?;
            let txn = BasicTxn::from_retry_attempt_io(io, 0, self.crdts.clone());
            // A refresh prepares its rows before this write. Each attempt
            // must still own the same cache, even after a same-CID re-add.
            if !super::ops::owns_refresh(
                &txn.systemstore(),
                self.collection_id,
                &self.version_id,
                self.generation,
            )
            .await
            .map_err(crate::error::retry_io_error)?
            {
                return Err(crate::error::retry_io_error(
                    crate::Error::CollectionVersionNotFound(self.version_id.clone()),
                ));
            }
            let generation = views::generation::Generation {
                id: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
                version_id: self.version_id.clone(),
                role: views::role::ViewRole::Maintains,
                sources: Vec::new(),
            };
            replace_cache_rows(
                &txn.headstore(),
                &txn.datastore(),
                self.collection_id,
                &self.version_id,
                generation,
                schema::ViewStorage::Materialized,
                &self.rows,
            )
            .await
            .map_err(|error| crate::error::retry_io_error(crate::Error::from(error)))?;
            let (io, callbacks) = txn.into_retry_attempt().map_err(retry_io_error)?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

#[cfg(test)]
#[path = "../../tests/view/cache_replace.rs"]
mod tests;

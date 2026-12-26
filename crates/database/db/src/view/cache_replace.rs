#[cfg(test)]
use datastore::BasicTxn;
use datastore::NamespaceView;
use storage::corekv::{IterOptions, Key};
#[cfg(test)]
use storage::corekv::{RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryTxn};
use storage::keys::datastore::ViewCacheKey;

/// Replaces the cached rows of the view `collection_id` with `rows` in the
/// transaction behind `datastore`. The old key range is read with
/// validation, so a row another transaction adds after the scan makes this
/// one conflict at commit instead of surviving the replacement.
pub(crate) async fn replace_cache_rows(
    datastore: &NamespaceView,
    collection_id: u32,
    rows: &[Vec<u8>],
) -> datastore::Result<()> {
    let prefix = ViewCacheKey::collection_prefix(collection_id);
    let opts = IterOptions::new()
        .with_prefix(prefix)
        .with_keys_only(true)
        .with_validation(true);
    let mut iter = datastore.iterator(opts).await?;
    let mut old_keys = Vec::new();
    while let Some(pair) = iter.next().await? {
        old_keys.push(pair.key.to_vec());
    }
    iter.close().await?;
    for key in old_keys {
        datastore.delete(&key).await?;
    }
    for (index, row) in rows.iter().enumerate() {
        let key = ViewCacheKey::new(collection_id, index as u64);
        datastore.set(&key.bytes(), row).await?;
    }
    Ok(())
}

/// One view cache replacement as its own retried transaction, fenced to the
/// root, definition and refresh generation it was prepared for.
#[cfg(test)]
pub(super) struct ReplaceViewCache {
    pub generation: u64,
    pub collection_id: u32,
    pub version_id: String,
    pub rows: Vec<Vec<u8>>,
    pub crdts: storage::Crdts,
}

#[cfg(test)]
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
            replace_cache_rows(&txn.datastore(), self.collection_id, &self.rows)
                .await
                .map_err(retry_io_error)?;
            let (io, callbacks) = txn.into_retry_attempt().map_err(retry_io_error)?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

#[cfg(test)]
#[path = "../../tests/view/cache_replace.rs"]
mod tests;

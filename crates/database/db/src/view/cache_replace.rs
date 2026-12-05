use datastore::BasicTxn;
use storage::corekv::{
    IterOptions, Key, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue, RetryTxn,
};
use storage::keys::datastore::ViewCacheKey;

pub(super) struct ReplaceViewCache {
    pub collection_id: u32,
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
            {
                let datastore = txn.datastore();
                let prefix = ViewCacheKey::collection_prefix(self.collection_id);
                let opts = IterOptions::new()
                    .with_prefix(prefix)
                    .with_keys_only(true)
                    .with_validation(true);
                let mut iter = datastore.iterator(opts).await.map_err(retry_io_error)?;
                let mut old_keys = Vec::new();
                while let Some(pair) = iter.next().await? {
                    old_keys.push(pair.key.to_vec());
                }
                iter.close().await?;
                for key in old_keys {
                    datastore.delete(&key).await.map_err(retry_io_error)?;
                }
                for (index, row) in self.rows.iter().enumerate() {
                    let key = ViewCacheKey::new(self.collection_id, index as u64);
                    datastore
                        .set(&key.bytes(), row)
                        .await
                        .map_err(retry_io_error)?;
                }
            }
            let (io, callbacks) = txn.into_retry_attempt().map_err(retry_io_error)?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

#[cfg(test)]
#[path = "../../tests/view/cache_replace.rs"]
mod tests;

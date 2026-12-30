use crate::corekv::{Error, IterOptions, Iterator, Key, Reader, Result, Store, Txn, Writer};
use crate::namespace::{Namespace, NamespacedStore};
use async_trait::async_trait;
/// Datastore - Document and collection data storage
///
/// The Datastore handles storage of document field values, primary keys,
/// secondary indexes, search engine artifacts, and view caching. It includes
/// automatic chunking for values larger than 1MB.
use bytes::Bytes;
use std::sync::Arc;

/// Chunk size for large values (1MB)
pub const CHUNK_SIZE: usize = 1_048_576;

// The count may be 256 even though every individual index fits in a byte.
fn extra_chunks(value_len: usize) -> Result<std::ops::Range<usize>> {
    let count = value_len.div_ceil(CHUNK_SIZE);
    if count > 256 {
        return Err(Error::Other(format!(
            "Value too large: {} bytes requires {} chunks (max 256 chunks = 256MB). Size: {:.2} MB",
            value_len,
            count,
            value_len as f64 / CHUNK_SIZE as f64
        )));
    }
    Ok(count..256)
}

/// Datastore provides storage for documents and collection data
#[derive(Clone)]
pub struct Datastore {
    store: NamespacedStore,
}

impl Datastore {
    /// Create a new Datastore
    pub fn new<S>(store: Arc<S>) -> Self
    where
        S: Store + 'static,
    {
        Self {
            store: NamespacedStore::new(store, Namespace::Datastore),
        }
    }
}

impl crate::corekv::private::Sealed for Datastore {}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Store for Datastore {
    fn crdts(&self) -> &crdt::Crdts {
        self.store.crdts()
    }

    /// Forwards the limit the wrapped store enforces, so a caller never takes a
    /// value the backend refuses.
    fn max_value_size(&self) -> Option<usize> {
        self.store.max_value_size()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> Result<std::ops::Range<u64>> {
        self.store.allocate(key, count).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn transaction_stats_handle(&self) -> Option<crate::backends::TransactionStatsHandle> {
        self.store.transaction_stats_handle()
    }

    async fn new_txn(&self, readonly: bool) -> Result<Box<dyn Txn>> {
        let txn = self.store.new_txn(readonly).await?;
        Ok(Box::new(DatastoreTxn { txn }))
    }

    async fn transact_retry(
        &self,
        options: crate::corekv::RetryOptions,
        attempt: crate::corekv::RetryAttempt,
    ) -> std::result::Result<crate::corekv::RetryAttemptValue, crate::corekv::RetryAttemptError>
    {
        // RetryTxn exposes the same raw Reader/Writer operations as
        // DatastoreTxn. Chunking is an explicit put/get_value helper rather
        // than an implicit trait behavior, so namespace forwarding preserves
        // its transaction semantics.
        self.store.transact_retry(options, attempt).await
    }

    async fn close(&self) -> Result<()> {
        self.store.close().await
    }
}

/// Datastore transaction with chunking support
pub struct DatastoreTxn {
    txn: Box<dyn Txn>,
}

impl DatastoreTxn {
    /// Check if a value needs chunking (> 1MB)
    fn needs_chunking(value: &[u8]) -> bool {
        value.len() > CHUNK_SIZE
    }

    /// Generate chunk key by appending a single-byte suffix
    #[doc(hidden)]
    pub fn chunk_key(base_key: &[u8], chunk_index: u8) -> Vec<u8> {
        let mut key = Vec::with_capacity(base_key.len() + 1);
        key.extend_from_slice(base_key);
        key.push(chunk_index);
        key
    }

    /// Put a value with automatic chunking if needed
    ///
    /// Values larger than CHUNK_SIZE (1MB) are automatically split into chunks.
    /// The maximum supported value size is 256MB (256 chunks).
    pub async fn put<K>(&mut self, key: &K, value: &[u8]) -> Result<()>
    where
        K: Key,
    {
        let key_bytes = key.bytes();

        if Self::needs_chunking(value) {
            // Split into chunks
            self.put_chunked(&key_bytes, value).await
        } else {
            // Single value - store directly at base key
            self.set(&key_bytes, value).await
        }
    }

    /// Get a value, reassembling chunks if needed
    ///
    /// This method automatically handles both chunked and non-chunked values:
    /// - Chunked values are stored at chunk_key(base, 0), chunk_key(base, 1), etc.
    /// - Non-chunked values are stored directly at the base key
    pub async fn get_value<K>(&self, key: &K) -> Result<Option<Bytes>>
    where
        K: Key,
    {
        let key_bytes = key.bytes();

        // Check if this is a chunked value by looking for chunk 0
        let chunk0_key = Self::chunk_key(&key_bytes, 0);
        if self.has(&chunk0_key).await? {
            // This is chunked, reassemble from chunks
            self.get_chunked(&key_bytes).await
        } else {
            // Not chunked, try to get the base key directly
            self.get(&key_bytes).await
        }
    }

    /// Delete a value, including all chunks if present
    ///
    /// This method handles both chunked and non-chunked values:
    /// - Deletes the base key (for non-chunked values)
    /// - Deletes all chunk keys (for chunked values)
    pub async fn delete_value<K>(&mut self, key: &K) -> Result<()>
    where
        K: Key,
    {
        let key_bytes = key.bytes();

        // Delete base key (for non-chunked values)
        // Note: delete() is a no-op for non-existent keys and returns Ok(()),
        // so we propagate any errors immediately as they indicate real problems
        self.delete(&key_bytes).await?;

        // Try to delete chunks (if they exist)
        let mut deleted_chunks = 0;
        let mut failed_chunks: Vec<(u8, Error)> = Vec::new();

        for i in 0..=255u8 {
            let chunk_key = Self::chunk_key(&key_bytes, i);
            match self.has(&chunk_key).await {
                Ok(true) => {
                    match self.delete(&chunk_key).await {
                        Ok(_) => deleted_chunks += 1,
                        Err(e) => {
                            tracing::error!(
                                chunk_index = i,
                                deleted_so_far = deleted_chunks,
                                error = %e,
                                "Failed to delete chunk during delete_value"
                            );
                            failed_chunks.push((i, e));
                            // Continue trying to delete remaining chunks
                        }
                    }
                }
                Ok(false) => break, // No more chunks
                Err(e) => {
                    tracing::error!(
                        chunk_index = i,
                        error = %e,
                        "Failed to check chunk existence during delete_value"
                    );
                    failed_chunks.push((i, e));
                    break;
                }
            }
        }

        if deleted_chunks > 0 {
            tracing::debug!(deleted_chunks = deleted_chunks, "Deleted chunked value");
        }

        // Return error if any chunk deletion failed, including all failures
        if !failed_chunks.is_empty() {
            let error_details: Vec<String> = failed_chunks
                .iter()
                .map(|(idx, err)| format!("chunk {}: {}", idx, err))
                .collect();
            return Err(Error::Other(format!(
                "Partial chunk deletion: deleted {} chunks, {} chunks failed: [{}]",
                deleted_chunks,
                failed_chunks.len(),
                error_details.join(", ")
            )));
        }

        Ok(())
    }

    /// Put a chunked value (internal)
    ///
    /// This method writes new chunks first (overwriting existing ones at the same indices),
    /// then deletes any extra old chunks. This ordering ensures that if a write fails,
    /// the old data is still intact (no data loss).
    async fn put_chunked(&mut self, key: &[u8], value: &[u8]) -> Result<()> {
        let extra = extra_chunks(value.len())?;
        let num_chunks = extra.start;

        // Write new chunks first (overwrites existing chunks at same indices)
        // This ensures that if write fails, old data is still intact
        for (i, chunk) in value.chunks(CHUNK_SIZE).enumerate() {
            let chunk_key = Self::chunk_key(key, i as u8);
            self.set(&chunk_key, chunk).await?;
        }

        let mut deleted_count = 0;
        for i in extra {
            let chunk_key = Self::chunk_key(key, i as u8);
            if self.has(&chunk_key).await? {
                self.delete(&chunk_key).await?;
                deleted_count += 1;
            } else {
                // No more old chunks exist
                break;
            }
        }

        if deleted_count > 0 {
            tracing::debug!(
                deleted_extra_chunks = deleted_count,
                "Deleted extra old chunks after writing new chunked value"
            );
        }

        tracing::debug!(
            chunks_written = num_chunks,
            value_size = value.len(),
            "Wrote chunked value"
        );

        Ok(())
    }

    /// Get a chunked value (internal)
    async fn get_chunked(&self, key: &[u8]) -> Result<Option<Bytes>> {
        let mut result = Vec::new();
        let mut chunks_found = 0;

        for i in 0..=255u8 {
            let chunk_key = Self::chunk_key(key, i);
            match self.get(&chunk_key).await? {
                Some(chunk) => {
                    result.extend_from_slice(&chunk);
                    chunks_found += 1;
                }
                None => break,
            }
        }

        if chunks_found > 0 {
            tracing::debug!(
                chunks_found = chunks_found,
                total_size = result.len(),
                "Reconstructed chunked value"
            );
            Ok(Some(result.into()))
        } else {
            Ok(None)
        }
    }
}

impl crate::corekv::private::Sealed for DatastoreTxn {}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Reader for DatastoreTxn {
    async fn get(&self, key: &[u8]) -> Result<Option<Bytes>> {
        self.txn.get(key).await
    }

    async fn get_parts(&self, key: &[u8], parts: &[u32]) -> Result<Option<Bytes>> {
        self.txn.get_parts(key, parts).await
    }

    async fn has(&self, key: &[u8]) -> Result<bool> {
        self.txn.has(key).await
    }

    async fn get_size(&self, key: &[u8]) -> Result<Option<usize>> {
        self.txn.get_size(key).await
    }

    async fn iterator(&self, opts: IterOptions) -> Result<Box<dyn Iterator>> {
        self.txn.iterator(opts).await
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Writer for DatastoreTxn {
    async fn merge_shared(&self, key: &[u8], operand: &[u8]) -> Result<()> {
        self.txn.merge_shared(key, operand).await
    }

    async fn append_shared(
        &self,
        log: &crate::corekv::AppendLog,
        entry: &[u8],
        once_key: Option<&[u8]>,
    ) -> Result<()> {
        self.txn.append_shared(log, entry, once_key).await
    }

    async fn truncate_log_shared(
        &self,
        log: &crate::corekv::AppendLog,
        positions: std::ops::RangeInclusive<u64>,
    ) -> Result<()> {
        self.txn.truncate_log_shared(log, positions).await
    }

    async fn appended(&self, log: &crate::corekv::AppendLog) -> Result<Vec<Vec<u8>>> {
        self.txn.appended(log).await
    }

    async fn set_shared(&self, key: &[u8], value: &[u8]) -> Result<()> {
        self.txn.set_shared(key, value).await
    }

    async fn delete_shared(&self, key: &[u8]) -> Result<()> {
        self.txn.delete_shared(key).await
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Txn for DatastoreTxn {
    fn set_savepoint(&mut self) -> Result<()> {
        self.txn.set_savepoint()
    }

    fn rollback_to_savepoint(&mut self) -> Result<()> {
        self.txn.rollback_to_savepoint()
    }

    fn release_savepoint(&mut self) -> Result<()> {
        self.txn.release_savepoint()
    }

    async fn commit(self: Box<Self>) -> Result<()> {
        self.txn.commit().await
    }

    fn discard(self: Box<Self>) {
        self.txn.discard()
    }

    fn on_commit(&mut self, callback: crate::corekv::OnCommit) -> Result<()> {
        self.txn.on_commit(callback)
    }

    fn on_abort(&mut self, callback: crate::corekv::OnAbort) {
        self.txn.on_abort(callback)
    }

    fn before_commit(&mut self, callback: crate::corekv::BeforeCommit) {
        self.txn.before_commit(callback)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn is_readonly(&self) -> bool {
        self.txn.is_readonly()
    }

    fn callback_count(&self) -> usize {
        self.txn.callback_count()
    }
}

// Tests extracted to crates/engine/storage/tests/integration/datastore_tests.rs

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.storage.chunk_limit")]
    fn the_cleanup_tail_starts_after_the_last_written_chunk() {
        let limit = 256 * CHUNK_SIZE;
        assert_eq!(extra_chunks(255 * CHUNK_SIZE).unwrap(), 255..256);
        assert!(extra_chunks(255 * CHUNK_SIZE + 1).unwrap().is_empty());
        assert!(extra_chunks(limit).unwrap().is_empty());
        assert!(
            matches!(extra_chunks(limit + 1),Err(Error::Other(message)) if message.contains("requires 257 chunks"))
        );
    }
}

//! Bounded streaming reads over materialized-view cache rows, holding the
//! transaction they read alive.

use async_trait::async_trait;
use query::error::QueryError;
use query::fetcher::{ViewCachePage, ViewCacheStream};
use views::CacheStream;

use crate::txn::{DbTxn, LentTxn};

/// Whether queries of the stored view `collection_id` run live at `txn`'s
/// snapshot, as it was `OnDemand` and no build of it has completed since.
pub(crate) async fn runs_live(txn: &DbTxn, collection_id: u32) -> query::error::Result<bool> {
    let failed = |error: &dyn std::fmt::Display| {
        QueryError::execution(format!("failed to read view generation: {error}"))
    };
    let headstore = txn.headstore().map_err(|error| failed(&error))?;
    views::generation::runs_live(&headstore, collection_id)
        .await
        .map_err(|error| failed(&error))
}

pub(crate) struct DbViewCacheStream {
    stream: CacheStream,
    held_txn: Option<LentTxn>,
    owned_txn: Option<DbTxn>,
}

impl DbViewCacheStream {
    pub(crate) async fn open_lent(txn: LentTxn, collection_id: u32) -> query::error::Result<Self> {
        let datastore = txn
            .datastore()
            .map_err(|error| QueryError::execution(format!("failed to get datastore: {error}")))?;
        let headstore = txn
            .headstore()
            .map_err(|error| QueryError::execution(format!("failed to get headstore: {error}")))?;
        let stream = CacheStream::open(&headstore, &datastore, collection_id).await?;
        Ok(Self {
            stream,
            held_txn: Some(txn),
            owned_txn: None,
        })
    }

    pub(crate) async fn open_owned(txn: DbTxn, collection_id: u32) -> query::error::Result<Self> {
        let datastore = txn
            .datastore()
            .map_err(|error| QueryError::execution(format!("failed to get datastore: {error}")))?;
        let headstore = txn
            .headstore()
            .map_err(|error| QueryError::execution(format!("failed to get headstore: {error}")))?;
        let stream = match CacheStream::open(&headstore, &datastore, collection_id).await {
            Ok(stream) => stream,
            Err(error) => {
                let _ = txn.discard();
                return Err(error.into());
            }
        };
        Ok(Self {
            stream,
            held_txn: None,
            owned_txn: Some(txn),
        })
    }

    fn release(&mut self) {
        self.held_txn = None;
        if let Some(txn) = self.owned_txn.take() {
            if let Err(error) = txn.discard() {
                tracing::warn!(%error, "failed to discard view cache stream transaction");
            }
        }
    }
}

impl Drop for DbViewCacheStream {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ViewCacheStream for DbViewCacheStream {
    async fn next_page(
        &mut self,
        max_items: usize,
        max_bytes: usize,
    ) -> query::error::Result<ViewCachePage> {
        let page = self.stream.next_page(max_items, max_bytes).await;
        if self.stream.is_closed() {
            self.release();
        }
        page
    }

    async fn close(&mut self) -> query::error::Result<()> {
        let closed = self.stream.close().await;
        self.release();
        closed
    }
}

//! Names the version of a Blob value on a node that asks no peer.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use blockstore::DefraBlockstore;
use query::fetcher::{BlobFetch, BlobFetched, BlobSource};

use super::blob::BlobSupply;
use crate::merge::DbMergeHandler;
use crate::DB;

/// The supply of a node without peers: brings nothing, names the version.
pub struct VersionOnly {
    /// Weak, because the database holds this supply.
    db: Weak<DB>,
}

impl VersionOnly {
    pub fn new(db: &Arc<DB>) -> Arc<Self> {
        Arc::new(Self {
            db: Arc::downgrade(db),
        })
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl BlobSupply for VersionOnly {
    async fn bring(&self, wanted: &BlobFetch) -> BlobFetched {
        let Some(db) = self.db.upgrade() else {
            return BlobFetched::Failed("the database is closing".into());
        };
        let Some((_, field)) = wanted.field.split_once('.') else {
            return BlobFetched::Failed(format!("the field {} names no collection", wanted.field));
        };
        let source = match BlobSource::parse(&wanted.source, wanted.sealed) {
            Ok(source) => source,
            Err(error) => return BlobFetched::Failed(error.to_string()),
        };
        // Built for this call only: kept in the struct it would hold the
        // database, and the database holds this supply.
        let blockstore = Arc::new(
            DefraBlockstore::new(Arc::clone(db.store()), true)
                .with_max_txn_retries(db.options().max_txn_retries())
                .placed_on(db.pool()),
        );
        let handler = DbMergeHandler::new_with_max_merge_depth(
            Arc::clone(&db),
            blockstore,
            db.options().max_merge_depth(),
        );
        match handler
            .blob_commit(&wanted.doc_id, field, source.root())
            .await
        {
            Ok(commit) => BlobFetched::Unavailable {
                version: commit.map(|cid| cid.to_string()),
            },
            Err(error) => BlobFetched::Failed(error.to_string()),
        }
    }
}

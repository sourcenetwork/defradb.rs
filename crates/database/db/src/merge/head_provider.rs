//! Document head provider implementation for P2P DocSync.
//!
//! This module provides a database-backed implementation of the `DocumentHeadProvider`
//! trait, allowing the P2P layer to query document heads for DocSync responses.

use std::str::FromStr;
use std::sync::Arc;

#[cfg(feature = "p2p")]
use async_trait::async_trait;
use cid::Cid;
use defra_core::{Block, CrdtDelta};
#[cfg(feature = "p2p")]
use document::DocID;
use storage::corekv::IterOptions;
use storage::keys::headstore::{HeadstoreDocKey, HeadstorePriorityKey};

#[cfg(feature = "p2p")]
use p2p::sync::DocumentHeadProvider;

#[cfg(feature = "p2p")]
use crate::collection::require_persisted_collection_short_id;
use crate::database::DB;

/// Typed error returned while reading document composite heads.
#[derive(Debug, thiserror::Error)]
pub(crate) enum HeadReadError {
    #[error("{context}: {source}")]
    Db {
        context: &'static str,
        #[source]
        source: Box<crate::Error>,
    },
    #[error("failed to iterate headstore: {}", crate::error::storage_detail(.0))]
    IterateHeadstore(#[source] Box<crate::Error>),
    #[error("{context}: {source}")]
    Storage {
        context: &'static str,
        #[source]
        source: storage::Error,
    },
    #[error("{context}: {source}")]
    Datastore {
        context: &'static str,
        #[source]
        source: datastore::Error,
    },
}

impl HeadReadError {
    fn db(context: &'static str, source: crate::Error) -> Self {
        Self::Db {
            context,
            source: Box::new(source),
        }
    }

    fn storage(context: &'static str, source: storage::Error) -> Self {
        Self::Storage { context, source }
    }

    fn datastore(context: &'static str, source: datastore::Error) -> Self {
        Self::Datastore { context, source }
    }
}

/// Database-backed document head provider.
///
/// This implementation queries the headstore for composite head CIDs
/// to respond to DocSync requests from peers.
pub struct DbHeadProvider {
    db: Arc<DB>,
}

impl DbHeadProvider {
    /// Create a new DbHeadProvider with the given database.
    pub fn new(db: Arc<DB>) -> Self {
        Self { db }
    }

    /// Returns the composite head CIDs for `doc_id`, falling back to the
    /// priority and block-ownership indexes when the headstore has none.
    pub(crate) async fn document_heads(&self, doc_id: &str) -> Result<Vec<Cid>, HeadReadError> {
        let txn = self
            .db
            .new_txn(true)
            .await
            .map_err(|e| HeadReadError::db("failed to create transaction", e))?;

        let headstore = txn
            .headstore()
            .map_err(|e| HeadReadError::db("failed to get headstore", e))?;
        let systemstore = txn
            .systemstore()
            .map_err(|e| HeadReadError::db("failed to get systemstore", e))?;

        let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id)
            .await
            .map_err(|e| HeadReadError::db("doc-ID mapping lookup failed", e))?
        else {
            return Ok(Vec::new());
        };
        if self
            .db
            .is_local_root(&systemstore, doc_ref.collection_short_id)
            .await
            .map_err(|e| HeadReadError::db("failed to load collection definition", e))?
        {
            return Ok(Vec::new());
        }
        let doc_short_id = doc_ref.doc_short_id;

        // Query composite heads with prefix /d/{doc_short_id}/C/
        let prefix = HeadstoreDocKey::field_prefix(doc_short_id, "C");
        let prefix_len = prefix.len();
        let opts = IterOptions::new().with_prefix(prefix);

        let mut iter = crate::block::heads::document::iterator(&headstore, opts)
            .await
            .map_err(|e| HeadReadError::IterateHeadstore(Box::new(e)))?;

        let mut cids = Vec::new();

        while let Some(pair) = iter
            .next()
            .await
            .map_err(|e| HeadReadError::storage("headstore iteration error", e))?
        {
            let cid_str = String::from_utf8_lossy(&pair.key[prefix_len..]);
            if let Ok(cid) = Cid::from_str(&cid_str) {
                cids.push(cid);
            }
        }

        iter.close()
            .await
            .map_err(|e| HeadReadError::storage("headstore close error", e))?;

        if cids.is_empty() {
            let blockstore = txn
                .blockstore()
                .map_err(|e| HeadReadError::db("failed to get blockstore", e))?;
            let mut priority_iter = headstore
                .iterator(
                    IterOptions::new()
                        .with_prefix(HeadstorePriorityKey::document_prefix(doc_short_id)),
                )
                .await
                .map_err(|e| HeadReadError::datastore("failed to iterate priority index", e))?;

            let cid_offset = HeadstorePriorityKey::cid_offset(doc_short_id);
            let mut max_priority: Option<u64> = None;

            while let Some(pair) = priority_iter
                .next()
                .await
                .map_err(|e| HeadReadError::storage("priority index iteration error", e))?
            {
                let cid_bytes = match pair.key.get(cid_offset..) {
                    Some(bytes) => bytes,
                    None => continue,
                };
                let Ok(cid) = Cid::try_from(cid_bytes) else {
                    continue;
                };

                let Some(block_bytes) = blockstore.get(&cid.to_bytes()).await.map_err(|e| {
                    HeadReadError::datastore("failed to read blockstore for priority index CID", e)
                })?
                else {
                    continue;
                };
                let Ok(block) = Block::from_dag_cbor(&block_bytes) else {
                    continue;
                };

                if !matches!(block.delta, CrdtDelta::Composite(_)) {
                    continue;
                }

                let priority = block.delta.priority();
                match max_priority {
                    Some(current) if priority < current => {}
                    Some(current) if priority == current => cids.push(cid),
                    _ => {
                        max_priority = Some(priority);
                        cids.clear();
                        cids.push(cid);
                    }
                }
            }

            priority_iter
                .close()
                .await
                .map_err(|e| HeadReadError::storage("priority index close error", e))?;
        }

        if cids.is_empty() {
            // Last-resort fallback (headstore wiped): walk the block-ownership
            // index for composites owned by this document and pick the highest
            // priority. Deltas no longer carry a docID, so ownership is the
            // only recoverable link.
            let blockstore = txn
                .blockstore()
                .map_err(|e| HeadReadError::db("failed to get blockstore", e))?;
            let mut owner_iter = systemstore
                .iterator(IterOptions::new().with_prefix(b"/d/b/".to_vec()))
                .await
                .map_err(|e| {
                    HeadReadError::datastore("failed to iterate block ownership index", e)
                })?;

            let owned_suffix = format!("/{}", doc_id);
            let mut owned_cids = Vec::new();
            while let Some(pair) = owner_iter
                .next()
                .await
                .map_err(|e| HeadReadError::storage("block ownership index iteration error", e))?
            {
                let key_str = String::from_utf8_lossy(&pair.key);
                if let Some(cid_str) = key_str
                    .strip_prefix("/d/b/")
                    .and_then(|rest| rest.strip_suffix(&owned_suffix))
                {
                    if let Ok(cid) = Cid::from_str(cid_str) {
                        owned_cids.push(cid);
                    }
                }
            }
            owner_iter
                .close()
                .await
                .map_err(|e| HeadReadError::storage("block ownership index close error", e))?;

            let mut max_priority: Option<u64> = None;
            for cid in owned_cids {
                let Some(block_bytes) = blockstore.get(&cid.to_bytes()).await.map_err(|e| {
                    HeadReadError::datastore("failed to read blockstore for owned CID", e)
                })?
                else {
                    continue;
                };
                let Ok(block) = Block::from_dag_cbor(&block_bytes) else {
                    continue;
                };
                if !matches!(block.delta, CrdtDelta::Composite(_)) {
                    continue;
                }
                let priority = block.delta.priority();
                match max_priority {
                    Some(current) if priority < current => {}
                    Some(current) if priority == current => cids.push(cid),
                    _ => {
                        max_priority = Some(priority);
                        cids.clear();
                        cids.push(cid);
                    }
                }
            }
        }

        Ok(cids)
    }
}

#[cfg(feature = "p2p")]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentHeadProvider for DbHeadProvider {
    async fn get_document_heads(&self, doc_id: &str) -> p2p::error::Result<Vec<Cid>> {
        self.document_heads(doc_id)
            .await
            .map_err(|e| p2p::error::Error::HeadProvider(e.to_string()))
    }

    async fn following_doc_ids(&self, doc_id: &str) -> p2p::error::Result<Vec<String>> {
        let failed = |e: crate::error::Error| {
            p2p::error::Error::HeadProvider(format!("chunk lookup failed: {e}"))
        };
        let txn = self.db.new_txn(true).await.map_err(failed)?;
        crate::chunk::follow::current_chunk_ids(&self.db, &txn, doc_id)
            .await
            .map_err(failed)
    }

    async fn get_collection_heads(&self, collection_id: &str) -> p2p::error::Result<Vec<Cid>> {
        if self
            .db
            .is_local_collection(collection_id)
            .await
            .map_err(|e| {
                p2p::error::Error::HeadProvider(format!(
                    "failed to load collection definition: {e}"
                ))
            })?
        {
            return Ok(Vec::new());
        }
        let txn = self.db.new_txn(true).await.map_err(|e| {
            p2p::error::Error::HeadProvider(format!("failed to create transaction: {}", e))
        })?;

        let systemstore = txn.systemstore().map_err(|e| {
            p2p::error::Error::HeadProvider(format!("failed to get systemstore: {}", e))
        })?;
        let headstore = txn.headstore().map_err(|e| {
            p2p::error::Error::HeadProvider(format!("failed to get headstore: {}", e))
        })?;

        let short_id = require_persisted_collection_short_id(&systemstore, collection_id)
            .await
            .map_err(|e| {
                p2p::error::Error::HeadProvider(format!("failed to load short id: {}", e))
            })?;
        let found = crate::block::heads::live_collection_heads(&headstore, short_id)
            .await
            .map_err(|e| {
                let e = crate::error::storage_detail(&e);
                {
                    p2p::error::Error::HeadProvider(format!(
                        "failed to read collection heads: {}",
                        e
                    ))
                }
            })?;

        Ok(found.live)
    }

    async fn get_document_json(
        &self,
        collection_id: &str,
        doc_id: &str,
    ) -> p2p::error::Result<Option<serde_json::Value>> {
        let failed = |message: String| p2p::error::Error::HeadProvider(message);
        let Some(collection) = self
            .db
            .find_collection_by_id(collection_id)
            .map_err(|error| failed(format!("failed to find collection: {error}")))?
        else {
            return Ok(None);
        };
        let txn = self
            .db
            .new_txn(true)
            .await
            .map_err(|error| failed(format!("failed to create transaction: {error}")))?;
        let datastore = txn
            .datastore()
            .map_err(|error| failed(format!("failed to get datastore: {error}")))?;
        let systemstore = txn
            .systemstore()
            .map_err(|error| failed(format!("failed to get systemstore: {error}")))?;
        let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id)
            .await
            .map_err(|error| failed(format!("doc-ID mapping lookup failed: {error}")))?
        else {
            return Ok(None);
        };
        let doc_id = DocID::from_string(doc_id)
            .map_err(|error| failed(format!("invalid document ID: {error}")))?;
        let Some((document, _)) = collection
            .get_with_datastore_include_deleted(&datastore, doc_ref.doc_short_id, &doc_id, false)
            .await
            .map_err(|error| failed(format!("document read failed: {error}")))?
        else {
            return Ok(None);
        };
        document
            .to_map()
            .map(|values| Some(serde_json::Value::Object(values.into_iter().collect())))
            .map_err(|error| failed(format!("document encoding failed: {error}")))
    }

    async fn collection_id_for_version(
        &self,
        version_id: &str,
    ) -> p2p::error::Result<Option<String>> {
        if version_id.is_empty() {
            return Ok(None);
        }
        if let Some(collection) =
            self.db
                .get_collection_by_version_id(version_id)
                .map_err(|error| {
                    p2p::error::Error::HeadProvider(format!(
                        "failed to read collection-version cache: {error}"
                    ))
                })?
        {
            return Ok((!collection.schema().is_placeholder
                && !collection.collection_id().is_empty())
            .then(|| collection.collection_id().to_string()));
        }
        let txn = self.db.new_txn(true).await.map_err(|error| {
            p2p::error::Error::HeadProvider(format!(
                "failed to create collection-version transaction: {error}"
            ))
        })?;
        let systemstore = txn.systemstore().map_err(|error| {
            p2p::error::Error::HeadProvider(format!(
                "failed to get collection-version systemstore: {error}"
            ))
        })?;
        use storage::corekv::Key;
        let failed = |error| {
            p2p::error::Error::HeadProvider(format!(
                "failed to resolve collection version {version_id}: {error}"
            ))
        };
        let key = storage::keys::CollectionKey::new(version_id);
        let Some(data) = systemstore
            .get(&key.bytes())
            .await
            .map_err(|error| failed(error.to_string()))?
        else {
            return Ok(None);
        };
        let collection: schema::CollectionVersion =
            serde_json::from_slice(&data).map_err(|error| failed(error.to_string()))?;
        Ok(
            (!collection.is_placeholder && !collection.collection_id.is_empty())
                .then_some(collection.collection_id),
        )
    }
}

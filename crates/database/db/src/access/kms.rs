//! Adapters bridging db types into the KMS trait surface.
//!
//! Kept in `crates/database/db` (not `crates/database/kms`) so the KMS crate doesn't depend on
//! `db`. Shared by both the node and the CLI node.

use async_trait::async_trait;
use bytes::Bytes;
use defra_core::thread_bounds::MaybeSend;
use std::future::Future;
use std::sync::{Arc, Weak};

use kms::{
    BlockDocIDResolver, BlockOwner, DocCollectionInfo, DocCollectionLookup, EncBlockStore,
    EncryptionCid, NodeAcpRead,
};

/// Runs `read` on `db`'s worker pool when it has one, so a KMS request the
/// network serves reads storage on a worker, never on a network thread.
async fn on_pool<T, F, Fut>(db: Arc<crate::DB>, read: F) -> kms::Result<T>
where
    F: OnPoolCallback<T, Fut> + MaybeSend + 'static,
    Fut: Future<Output = kms::Result<T>> + 'static,
    T: MaybeSend + 'static,
{
    #[cfg(not(target_arch = "wasm32"))]
    {
        let pool = db.pool().cloned();
        workers::run_on(pool.as_ref(), workers::Target::LeastLoaded, move || {
            read(db)
        })
        .await
        .map_err(|error| kms::Error::Storage(error.report("KMS storage read").to_string()))?
    }
    // A browser's one worker is the page's thread: the read runs where it
    // is asked for.
    #[cfg(target_arch = "wasm32")]
    read(db).await
}

/// Resolves doc_id → collection via the DB headstore (Go's
/// `RetrieveCollectionFromDocID` port).
///
/// Holds a [`Weak`] back-reference to the DB: the DB owns the KMS (and the KMS
/// owns this adapter), so a strong `Arc<DB>` here would form a reference cycle
/// that keeps the DB — and its storage lock — alive forever (#976). Each call
/// upgrades the weak handle; if the DB is gone the node is shutting down, so we
/// report no collection.
pub struct DbDocCollectionLookup {
    db: Weak<crate::DB>,
}

impl DbDocCollectionLookup {
    pub fn new(db: Arc<crate::DB>) -> Self {
        Self {
            db: Arc::downgrade(&db),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocCollectionLookup for DbDocCollectionLookup {
    async fn collection_for_doc(&self, doc_id: &str) -> kms::Result<Option<DocCollectionInfo>> {
        let Some(db) = self.db.upgrade() else {
            // DB dropped → node shutting down → treat as "no collection".
            return Ok(None);
        };
        let doc_id = doc_id.to_owned();
        on_pool(db, move |db| async move {
            match crate::resolve_collection_from_doc_id(&db, &doc_id).await {
                Ok(Some(info)) => Ok(Some(DocCollectionInfo {
                    collection_id: info.collection_id,
                    policy_id: info.policy_id,
                    resource_name: info.resource_name,
                    is_branchable: info.is_branchable,
                    chunk_collection_ids: info.chunk_collection_ids,
                })),
                Ok(None) => Ok(None),
                Err(e) => Err(kms::Error::Storage(e.to_string())),
            }
        })
        .await
    }
}

/// Resolves which documents own a block via the systemstore ownership
/// index (Go's `ResolveBlockDocIDs` port). Weak back-reference for the
/// same cycle reason as [`DbDocCollectionLookup`].
pub struct DbBlockDocIDResolver {
    db: Weak<crate::DB>,
}

impl DbBlockDocIDResolver {
    pub fn new(db: Arc<crate::DB>) -> Self {
        Self {
            db: Arc::downgrade(&db),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl BlockDocIDResolver for DbBlockDocIDResolver {
    async fn owners_of_block(&self, cid: &EncryptionCid) -> kms::Result<Vec<BlockOwner>> {
        let Some(db) = self.db.upgrade() else {
            return Ok(Vec::new());
        };
        let cid = cid.to_string();
        on_pool(db, move |db| async move {
            let txn = db
                .new_txn(true)
                .await
                .map_err(|e| kms::Error::Storage(e.to_string()))?;
            let systemstore = txn
                .systemstore()
                .map_err(|e| kms::Error::Storage(e.to_string()))?;
            let doc_ids = crate::docid::map::get_doc_ids_for_block(&systemstore, &cid)
                .await
                .map_err(|e| kms::Error::Storage(e.to_string()))?;
            drop(systemstore);
            // `@chunk` chunks have no policy, so their keys follow their parent's
            // readers, old chunks included.
            let owners = crate::chunk::access::read_owners(&db, &txn, doc_ids)
                .await
                .map_err(|e| kms::Error::Storage(e.to_string()));
            let _ = txn.discard();
            owners
        })
        .await
    }
}

/// Durable `Encryption`-block store backing the KMS `BlockstoreKeyStore`.
///
/// Mirrors Go's `internal/kms/enc_store.go`: reads the encstore→blockstore
/// (the same order as the merge decrypt path) and writes new blocks to the
/// durable blockstore. This lets the KMS serve a DEK for ANY encrypted write,
/// including blocks written by the legacy auto-commit path.
///
/// Holds only [`Weak`] back-references (no `Arc<DB>`, no `Arc<blockstore>`):
/// both `Arc<DB>` and the blockstore's `Arc<Store>` keep the underlying store —
/// and thus its exclusive storage lock — alive forever via the
/// DB→KMS→`KeyStore`→adapter cycle, so the lock never releases on node close
/// and reopening the same data dir fails (#976). The owning `Arc`s live on the
/// node (the DB itself, and the shared KMS `DefraBlockstore` parked alongside
/// it), so they drop on node teardown and the lock is freed.
///
/// The blockstore is held as a `Weak` to the SAME shared instance the rest of
/// the node uses, preserving its in-process block cache. That cache matters for
/// correctness, not just speed: a fresh per-call blockstore misses a DEK that
/// was just written, forcing a redundant cross-peer fetch + `put` whose
/// independent write transaction conflicts with the in-flight merge txn
/// ("transaction conflict. Please retry") and aborts the merge.
pub struct DbEncBlockStore {
    db: Weak<crate::DB>,
    blockstore: Weak<dyn blockstore::Blockstore>,
}

impl DbEncBlockStore {
    /// `blockstore` must be the node's shared durable blockstore; the caller
    /// must keep the underlying `Arc` alive (for example via
    /// [`crate::DB::set_kms_blockstore`]) for the node's lifetime (see struct
    /// docs). If a [`blockstore::DynBlockstore`] wrapper is passed, this
    /// downgrades its inner `Arc` so a transient wrapper clone dropping cannot
    /// sever the weak reference.
    pub fn new(db: Arc<crate::DB>, blockstore: Arc<dyn blockstore::Blockstore>) -> Self {
        let blockstore = if let Some(erased) =
            (&*blockstore as &dyn std::any::Any).downcast_ref::<blockstore::DynBlockstore>()
        {
            Arc::downgrade(erased.inner())
        } else {
            Arc::downgrade(&blockstore)
        };
        Self {
            db: Arc::downgrade(&db),
            blockstore,
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl EncBlockStore for DbEncBlockStore {
    async fn get_block(&self, cid: &EncryptionCid) -> kms::Result<Option<Bytes>> {
        let Some(db) = self.db.upgrade() else {
            // DB dropped → node shutting down → nothing to serve.
            return Ok(None);
        };
        // Mirror the merge decrypt path: encstore first, then blockstore.
        let key = cid.to_bytes();
        let from_encstore = on_pool(db, move |db| async move {
            let txn = db
                .new_txn(true)
                .await
                .map_err(|e| kms::Error::Storage(e.to_string()))?;
            let encstore = txn
                .encstore()
                .map_err(|e| kms::Error::Storage(e.to_string()))?;
            encstore
                .get(&key)
                .await
                .map_err(|e| kms::Error::Storage(e.to_string()))
        })
        .await?;
        if let Some(bytes) = from_encstore {
            return Ok(Some(bytes));
        }
        let Some(blockstore) = self.blockstore.upgrade() else {
            return Ok(None);
        };
        match blockstore
            .get(cid)
            .await
            .map_err(|e| kms::Error::Storage(e.to_string()))?
        {
            Some(bytes) => Ok(Some(bytes)),
            None => Ok(None),
        }
    }

    async fn put_block(&self, cid: EncryptionCid, bytes: Bytes) -> kms::Result<()> {
        let Some(blockstore) = self.blockstore.upgrade() else {
            return Err(kms::Error::Storage("blockstore gone".into()));
        };
        blockstore
            .put(&cid, &bytes)
            .await
            .map_err(|e| kms::Error::Storage(e.to_string()))
    }
}

/// Bridges the node NAC manager into the KMS `NodeAcpRead` trait.
pub struct DbNodeAcpRead {
    nac: Arc<dyn crate::NacManagerApi>,
}

impl DbNodeAcpRead {
    pub fn new(nac: Arc<dyn crate::NacManagerApi>) -> Self {
        Self { nac }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl NodeAcpRead for DbNodeAcpRead {
    async fn check_node_permission(
        &self,
        identity: &identity::Did,
        permission: &str,
    ) -> kms::Result<bool> {
        let perm = match permission {
            "read-document" => acp::nac::NodePermission::DocumentRead,
            other => {
                return Err(acp::Error::PermissionDenied(format!(
                    "unknown node permission {other}"
                ))
                .into())
            }
        };
        self.nac
            .check_permission(identity, perm)
            .await
            .map_err(|e| kms::Error::from(acp::Error::Storage(e.to_string())))
    }
}

trait OnPoolCallback<T, Fut>: FnOnce(Arc<crate::DB>) -> Fut
where
    Fut: Future<Output = kms::Result<T>> + 'static,
    T: MaybeSend + 'static,
{
}

impl<CallbackImplementation, T, Fut> OnPoolCallback<T, Fut> for CallbackImplementation
where
    Fut: Future<Output = kms::Result<T>> + 'static,
    T: MaybeSend + 'static,
    CallbackImplementation: FnOnce(Arc<crate::DB>) -> Fut + ?Sized,
{
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use blockstore::{DefraBlockstore, DynBlockstore};
    use defra_core::block::generate_cid_from_bytes;
    use storage::RegolithStore;

    #[test]
    fn db_enc_block_store_survives_dropping_transient_dyn_wrapper() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let db = Arc::new(crate::DB::from_arc(Arc::clone(&store)).unwrap());
            let bs = Arc::new(DefraBlockstore::new(store, true));

            let transient = DynBlockstore::into_dyn_arc(Arc::clone(&bs));
            let enc = DbEncBlockStore::new(Arc::clone(&db), transient);

            let payload = Bytes::from_static(b"enc-block-payload");
            let cid = generate_cid_from_bytes(&payload).unwrap();
            enc.put_block(cid, payload.clone()).await.unwrap();
            assert_eq!(enc.get_block(&cid).await.unwrap(), Some(payload));

            drop(bs);
            assert!(enc.get_block(&cid).await.unwrap().is_none());
            assert!(enc
                .put_block(cid, Bytes::from_static(b"after-drop"))
                .await
                .is_err());
        })
        .unwrap();
    }
}

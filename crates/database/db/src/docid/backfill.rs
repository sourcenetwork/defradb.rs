//! Bitmap initialization before an opened database is handed to its callers.

use datastore::{BasicTxn, NamespaceView};
use rapidhash::{HashMapExt, RapidHashMap};
use schema::CollectionVersion;
use storage::corekv::{
    IterOptions, Key, RetryAttemptError, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue,
    RetryTxn, Store,
};
use storage::keys::systemstore::CollectionKey;
use storage::keys::DocIDBitmapKey;
use storage::merge::docid_bitmap::operand_from_ids;

use crate::error::{Error, Result};
use crate::DB;

const SEED_IDS: usize = 8_000;

pub(crate) async fn run(db: &DB) -> Result<()> {
    let attempt = Backfill {
        crdts: db.crdts().clone(),
    };
    db.store()
        .transact_retry(db.options().retry_options(), Box::new(attempt))
        .await
        .map_err(|error| match error.downcast_abort::<Error>() {
            Ok(error) => error,
            Err(error) => Error::Storage(error.into_storage()),
        })?;
    Ok(())
}

struct Backfill {
    crdts: storage::Crdts,
}

impl RetryAttemptFn for Backfill {
    fn run<'attempt>(
        &'attempt mut self,
        retry: &'attempt mut dyn RetryTxn,
    ) -> RetryAttemptFuture<'attempt> {
        Box::pin(async move {
            let txn =
                BasicTxn::from_retry_attempt_io(retry.begin_attempt_io()?, 0, self.crdts.clone());
            rebuild(&txn)
                .await
                .map_err(|error| RetryAttemptError::Abort(Box::new(error)))?;
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(|error| crate::error::retry_io_error(error.into()))?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

struct Root {
    collection_id: String,
    name: String,
    enabled: bool,
}

async fn rebuild(txn: &BasicTxn) -> Result<()> {
    let systemstore = txn.systemstore();
    let mut iter = systemstore
        .iterator(
            IterOptions::new()
                .with_prefix(CollectionKey::collection_prefix())
                .with_validation(true),
        )
        .await
        .map_err(Error::from)?;
    let mut roots: RapidHashMap<u32, Root> = RapidHashMap::new();
    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
        let mut version = match serde_json::from_slice::<CollectionVersion>(&pair.value) {
            Ok(version) => version,
            Err(error) => {
                tracing::warn!(%error, "Failed to deserialize collection version during bitmap rebuild");
                continue;
            }
        };
        crate::collection::populate_collection_root_id(&systemstore, &mut version).await?;
        let root = roots
            .entry(version.resolved_root_id())
            .or_insert_with(|| Root {
                collection_id: version.collection_id.clone(),
                name: version.name.clone(),
                enabled: false,
            });
        root.enabled |= version.docid_bitmap;
    }
    iter.close().await.map_err(Error::Storage)?;
    let datastore = txn.datastore();
    for (short_id, root) in roots {
        if root.enabled {
            // The reset, marker and all seed chunks commit together, or none do.
            super::bitmap::rebuild(&datastore, short_id, [], []).await?;
            seed(
                &datastore,
                &root,
                short_id,
                false,
                storage::keys::DOC_KEY_PREFIX,
            )
            .await?;
            seed(
                &datastore,
                &root,
                short_id,
                true,
                storage::keys::DELETED_KEY_PREFIX,
            )
            .await?;
        } else {
            super::bitmap::disable(&datastore, short_id).await?;
        }
    }
    Ok(())
}

async fn seed(
    datastore: &NamespaceView,
    root: &Root,
    short_id: u32,
    deleted: bool,
    prefix: &[u8],
) -> Result<()> {
    let mut prefix = prefix.to_vec();
    prefix.extend_from_slice(root.collection_id.as_bytes());
    prefix.push(storage::keys::SEPARATOR);
    let prefix_len = prefix.len();
    let mut iter = datastore
        .iterator(IterOptions::new().with_prefix(prefix).with_validation(true))
        .await
        .map_err(Error::from)?;
    let mut ids = Vec::with_capacity(SEED_IDS);
    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
        let id = storage::keys::decode_doc_short_id(&pair.key[prefix_len..]).map_err(|error| {
            Error::Other(format!(
                "cannot seed the DocID bitmap of collection '{}': a key under it holds no document short ID: {error}",
                root.name
            ))
        })?;
        ids.push(id);
        if ids.len() == SEED_IDS {
            merge_seed(datastore, short_id, std::mem::take(&mut ids), deleted).await?;
        }
    }
    iter.close().await.map_err(Error::Storage)?;
    if !ids.is_empty() {
        merge_seed(datastore, short_id, ids, deleted).await?;
    }
    Ok(())
}

async fn merge_seed(
    datastore: &NamespaceView,
    short_id: u32,
    ids: Vec<u64>,
    deleted: bool,
) -> Result<()> {
    let operand = if deleted {
        operand_from_ids([], ids)
    } else {
        operand_from_ids(ids, [])
    };
    datastore
        .merge(&DocIDBitmapKey::new(short_id).bytes(), &operand)
        .await
        .map_err(Error::from)
}

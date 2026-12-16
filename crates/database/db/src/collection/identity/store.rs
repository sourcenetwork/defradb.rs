use cid::Cid;
use datastore::NamespaceView;
use rapidhash::{HashMapExt as _, RapidHashMap};
use storage::corekv::IterOptions;

use super::{keys, CollectionVersionRecord};
use crate::{Error, Result};

/// Store the version `record`, encoded as `bytes` with CID `cid`: a
/// content-addressed block and blind puts of its index entries.
pub(crate) async fn put_version(
    systemstore: &NamespaceView,
    blockstore: &NamespaceView,
    record: &CollectionVersionRecord,
    cid: &Cid,
    bytes: &[u8],
) -> Result<()> {
    blockstore
        .set(&cid.to_bytes(), bytes)
        .await
        .map_err(Error::from)?;
    let text = cid.to_string();
    systemstore
        .set(
            &keys::version(&record.body.collection, cid),
            text.as_bytes(),
        )
        .await
        .map_err(Error::from)?;
    systemstore
        .set(&keys::record(&record.body.version), text.as_bytes())
        .await
        .map_err(Error::from)?;
    systemstore
        .set(
            &keys::collection(&record.body.policy, &record.body.collection),
            record.body.collection.as_bytes(),
        )
        .await
        .map_err(Error::from)
}

/// Whether the node holds the version record `cid` of `collection_id`.
pub(crate) async fn holds_version(
    systemstore: &NamespaceView,
    collection_id: &str,
    cid: &Cid,
) -> Result<bool> {
    Ok(systemstore
        .get_parts(&keys::version(collection_id, cid), &[])
        .await
        .map_err(Error::from)?
        .is_some())
}

/// The collections of `policy_id` the node holds a version of, read without
/// validation.
pub(crate) async fn policy_collections(
    systemstore: &NamespaceView,
    policy_id: &str,
) -> Result<Vec<String>> {
    let options = IterOptions::new()
        .with_prefix(keys::collections(policy_id))
        .with_validation(false);
    let mut iter = systemstore.iterator(options).await.map_err(Error::from)?;
    let mut ids = Vec::new();
    while let Some(entry) = iter.next().await.map_err(Error::from)? {
        ids.push(String::from_utf8_lossy(&entry.value).into_owned());
    }
    Ok(ids)
}

/// Every version record of `collection_id` the node holds, by CID, read
/// without validation: records are never changed or removed.
pub(crate) async fn held_versions(
    systemstore: &NamespaceView,
    blockstore: &NamespaceView,
    collection_id: &str,
) -> Result<RapidHashMap<Cid, CollectionVersionRecord>> {
    let options = IterOptions::new()
        .with_prefix(keys::versions(collection_id))
        .with_validation(false);
    let mut iter = systemstore.iterator(options).await.map_err(Error::from)?;
    let mut cids = Vec::new();
    while let Some(entry) = iter.next().await.map_err(Error::from)? {
        let text = String::from_utf8_lossy(&entry.value).into_owned();
        let cid: Cid = text.parse().map_err(|e| {
            Error::Other(format!(
                "collection {collection_id}: version index '{text}': {e}"
            ))
        })?;
        cids.push(cid);
    }
    drop(iter);
    let mut records = RapidHashMap::with_capacity(cids.len());
    for cid in cids {
        let Some(bytes) = blockstore.get(&cid.to_bytes()).await.map_err(Error::from)? else {
            continue;
        };
        let record = CollectionVersionRecord::decode(&bytes)
            .map_err(|e| Error::Other(format!("collection version record {cid}: {e}")))?;
        records.insert(cid, record);
    }
    Ok(records)
}

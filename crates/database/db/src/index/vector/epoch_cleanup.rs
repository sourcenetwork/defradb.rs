//! Durable vector epoch retirement and bounded recovery.

use async_trait::async_trait;
use storage::corekv::{IterOptions, MaybeSend, Reader, Writer};
use storage::encoding::decode_uvarint_ascending;
use storage::keys::datastore::{vector_epoch_cleanup_key, vector_live_epoch_key};

use super::index::read_live_epoch;
use super::store::KvNodeStore;
use crate::index::pages::{Page, PAGE_ITEMS};
use crate::{Error, Result, DB};

#[derive(serde::Deserialize, serde::Serialize)]
struct Cleanup {
    epoch: u32,
    after: Option<Vec<u8>>,
}

pub(crate) async fn begin<T>(txn: &mut T, collection: u32, index: u32) -> Result<bool>
where
    T: Reader + Writer + MaybeSend,
{
    let key = vector_epoch_cleanup_key(collection, index);
    if txn.get(&key).await?.is_some() {
        return Ok(false);
    }
    let epoch = read_live_epoch(txn, collection, index).await?;
    let next = epoch
        .checked_add(1)
        .ok_or_else(|| Error::Other("vector index: live epoch exhausted".into()))?;
    let cleanup = serde_json::to_vec(&Cleanup { epoch, after: None }).map_err(|source| {
        Error::VectorEpochJson {
            operation: "encode cleanup",
            source,
        }
    })?;
    txn.set(
        &vector_live_epoch_key(collection, index),
        &next.to_be_bytes(),
    )
    .await?;
    txn.set(&key, &cleanup).await?;
    Ok(true)
}

pub(crate) async fn cleanup<T>(
    txn: &mut T,
    collection: u32,
    index: u32,
    limit: usize,
) -> Result<bool>
where
    T: Reader + Writer + MaybeSend,
{
    cleanup_counted(txn, collection, index, limit)
        .await
        .map(|(done, _)| done)
}

async fn cleanup_counted<T>(
    txn: &mut T,
    collection: u32,
    index: u32,
    limit: usize,
) -> Result<(bool, usize)>
where
    T: Reader + Writer + MaybeSend,
{
    let key = vector_epoch_cleanup_key(collection, index);
    let Some(bytes) = txn.get(&key).await? else {
        return Ok((true, 0));
    };
    let mut progress: Cleanup =
        serde_json::from_slice(&bytes).map_err(|source| Error::VectorEpochJson {
            operation: "decode cleanup",
            source,
        })?;
    let (removed, last) = KvNodeStore::new(txn, collection, index, progress.epoch)
        .remove_page(progress.after.as_deref(), limit)
        .await?;
    if removed < limit.max(1) {
        txn.delete(&key).await?;
        return Ok((true, removed));
    }
    progress.after = last;
    let bytes = serde_json::to_vec(&progress).map_err(|source| Error::VectorEpochJson {
        operation: "encode cleanup",
        source,
    })?;
    txn.set(&key, &bytes).await?;
    Ok((false, removed))
}

pub(crate) async fn remove_page<T>(
    txn: &mut T,
    collection: u32,
    index: u32,
    after: Option<&[u8]>,
    limit: usize,
) -> Result<(usize, Option<Vec<u8>>)>
where
    T: Reader + Writer + MaybeSend,
{
    let result = clear_page(txn, collection, index, after, limit).await?;
    if result.0 < limit.max(1) {
        txn.delete(&vector_live_epoch_key(collection, index))
            .await?;
        txn.delete(&vector_epoch_cleanup_key(collection, index))
            .await?;
    }
    Ok(result)
}

pub(crate) async fn clear_page<T>(
    txn: &mut T,
    collection: u32,
    index: u32,
    after: Option<&[u8]>,
    limit: usize,
) -> Result<(usize, Option<Vec<u8>>)>
where
    T: Reader + Writer + MaybeSend,
{
    let limit = limit.max(1);
    let (done, removed) = cleanup_counted(txn, collection, index, limit).await?;
    if !done {
        return Ok((removed, None));
    }
    let epoch = read_live_epoch(txn, collection, index).await?;
    let (live_removed, last) = KvNodeStore::new(txn, collection, index, epoch)
        .remove_page(after, limit - removed)
        .await?;
    Ok((removed + live_removed, last))
}

pub(crate) struct CleanupPage {
    pub collection: u32,
    pub index: u32,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for CleanupPage {
    type Output = bool;

    async fn run(&mut self, txn: &mut datastore::BasicTxn, size: usize) -> Result<bool> {
        cleanup(&mut txn.datastore(), self.collection, self.index, size).await
    }
}

impl DB {
    pub(crate) async fn resume_vector_epoch_cleanups(&self) -> Result<()> {
        let mut after: Option<Vec<u8>> = None;
        loop {
            let txn = self.new_txn(true).await?;
            let mut options = IterOptions::new()
                .with_prefix(b"/vmeta/".to_vec())
                .with_keys_only(true);
            if let Some(mut key) = after.take() {
                key.push(0);
                options = options.with_start(key);
            }
            let mut keys = Vec::new();
            {
                let data = txn.datastore()?;
                let mut iter = data.iterator(options).await?;
                while keys.len() < PAGE_ITEMS {
                    let Some(pair) = iter.next().await? else {
                        break;
                    };
                    keys.push(pair.key);
                }
                iter.close().await?;
            }
            txn.discard()?;
            after = keys.last().cloned();
            for key in &keys {
                if !key.ends_with(b"/cleanup") {
                    continue;
                }
                let malformed =
                    || Error::Other(format!("vector index: malformed cleanup key {key:?}"));
                let (rest, collection) =
                    decode_uvarint_ascending(&key[b"/vmeta/".len()..]).map_err(|_| malformed())?;
                let rest = rest.strip_prefix(b"/").ok_or_else(malformed)?;
                let (rest, index) = decode_uvarint_ascending(rest).map_err(|_| malformed())?;
                if rest != b"/cleanup" {
                    return Err(malformed());
                }
                let collection = u32::try_from(collection).map_err(|_| malformed())?;
                let index = u32::try_from(index).map_err(|_| malformed())?;
                let mut size = PAGE_ITEMS;
                while !self
                    .run_page(CleanupPage { collection, index }, &mut size)
                    .await?
                {}
            }
            if keys.len() < PAGE_ITEMS {
                return Ok(());
            }
        }
    }
}

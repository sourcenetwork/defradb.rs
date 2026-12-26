//! Bytes of a Blob value read only through the document that owns its pieces.

use std::ops::Range;

use async_trait::async_trait;
use pieces::{ListRoot, PieceList};
use query::fetcher::{BlobFetch, BlobFetched, BlobMissing, BlobReadError, BlobRequest};
use storage::corekv::MaybeSendSync;
use storage::stores::piece_store::{places_under, PieceStore};

use crate::DB;

/// Brings the pieces a read found missing, from wherever the node can get them.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait BlobSupply: MaybeSendSync {
    /// Stores what `wanted` lacks, recorded as its document's.
    async fn bring(&self, wanted: &BlobFetch) -> BlobFetched;
}

/// Whether `doc_id` owns the pieces of `root` here.
async fn owns(
    systemstore: &datastore::NamespaceView,
    root: ListRoot,
    doc_id: &str,
) -> Result<bool, BlobReadError> {
    crate::docid::map::owns_pieces(systemstore, &root, doc_id)
        .await
        .map_err(|error| BlobReadError::Storage(storage::Error::Other(error.to_string())))
}

/// The piece list `root`, when `doc_id` has it and every piece under the ranges
/// `wanted` names for a value of that many stored bytes.
pub async fn held_list<F>(
    systemstore: &datastore::NamespaceView,
    pieces: &PieceStore,
    root: ListRoot,
    doc_id: &str,
    wanted: F,
) -> Result<PieceList, BlobReadError>
where
    F: FnOnce(u64) -> Vec<Range<u64>>,
{
    if owns(systemstore, root, doc_id).await? {
        return pieces
            .get_list(root)
            .await?
            .ok_or(BlobReadError::NotHere(BlobMissing::List));
    }
    fetched_list(pieces, root, doc_id, wanted).await
}

/// The piece list `root` fetched for `doc_id`, when every piece under the ranges
/// `wanted` names for a value of that many stored bytes was fetched too.
async fn fetched_list<F>(
    pieces: &PieceStore,
    root: ListRoot,
    doc_id: &str,
    wanted: F,
) -> Result<PieceList, BlobReadError>
where
    F: FnOnce(u64) -> Vec<Range<u64>>,
{
    let missing_list = BlobReadError::NotHere(BlobMissing::List);
    if !pieces.fetched_list(doc_id, root).await? {
        return Err(missing_list);
    }
    let Some(list) = pieces.get_list(root).await? else {
        return Err(missing_list);
    };
    let places = pieces
        .unfetched(doc_id, &list, &wanted(list.total_len()))
        .await?;
    if places.is_empty() {
        Ok(list)
    } else {
        Err(BlobReadError::NotHere(BlobMissing::Pieces(places)))
    }
}

/// Whether `doc_id` has every piece of `root` here, by its own records.
pub(crate) async fn holds_all(
    systemstore: &datastore::NamespaceView,
    pieces: &PieceStore,
    root: ListRoot,
    doc_id: &str,
) -> Result<bool, BlobReadError> {
    match held_list(systemstore, pieces, root, doc_id, |stored| {
        std::iter::once(0..stored).collect()
    })
    .await
    {
        Ok(_) => Ok(true),
        Err(BlobReadError::NotHere(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// `request`'s bytes if `request.doc_id` owns the pieces of the value's root or
/// fetched the pieces the range reads.
pub(crate) async fn owned_bytes(
    systemstore: &datastore::NamespaceView,
    pieces: &PieceStore,
    request: &BlobRequest,
) -> Result<Vec<u8>, BlobReadError> {
    let root = request.source.root();
    if !owns(systemstore, root, &request.doc_id).await? {
        fetched_list(pieces, root, &request.doc_id, |stored| {
            request
                .source
                .stored_ranges(request.offset, request.len, stored)
        })
        .await?;
    }
    match query::fetcher::read_blob_bytes(pieces, request.source, request.offset, request.len).await
    {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.is_missing_piece() => Err(lost(pieces, request).await?),
        Err(error) => Err(BlobReadError::Storage(error)),
    }
}

/// What to fetch again when the records say the bytes are here and the store
/// lost some of them.
async fn lost(pieces: &PieceStore, request: &BlobRequest) -> Result<BlobReadError, BlobReadError> {
    let missing = match pieces.get_list(request.source.root()).await? {
        None => BlobMissing::List,
        Some(list) => {
            let ranges =
                request
                    .source
                    .stored_ranges(request.offset, request.len, list.total_len());
            BlobMissing::Pieces(places_under(&list, &ranges))
        }
    };
    Ok(BlobReadError::NotHere(missing))
}

/// [`holds_all`] against what has committed.
pub(crate) async fn committed_local(
    db: &DB,
    doc_id: &str,
    source: &query::fetcher::BlobSource,
) -> Result<bool, BlobReadError> {
    let txn = db
        .new_txn(true)
        .await
        .map_err(|error| BlobReadError::Storage(storage::Error::Other(error.to_string())))?;
    let result = match txn.systemstore() {
        Ok(systemstore) => holds_all(&systemstore, db.piece_store(), source.root(), doc_id).await,
        Err(error) => Err(BlobReadError::Storage(storage::Error::Other(
            error.to_string(),
        ))),
    };
    let _ = txn.discard();
    result
}

/// `request`'s bytes against what has committed, with no transaction of its own.
pub(crate) async fn committed_bytes(
    db: &DB,
    request: &BlobRequest,
) -> Result<Vec<u8>, BlobReadError> {
    let txn = db
        .new_txn(true)
        .await
        .map_err(|error| BlobReadError::Storage(storage::Error::Other(error.to_string())))?;
    let result = match txn.systemstore() {
        Ok(systemstore) => owned_bytes(&systemstore, db.piece_store(), request).await,
        Err(error) => Err(BlobReadError::Storage(storage::Error::Other(
            error.to_string(),
        ))),
    };
    let _ = txn.discard();
    result
}

//! Bytes of a Blob value read only through the document that owns its pieces.

use std::ops::Range;

use async_trait::async_trait;
use pieces::{ListRoot, PieceList};
use query::fetcher::{BlobFetch, BlobFetched, BlobHeld, BlobMissing, BlobRequest};
use storage::corekv::MaybeSendSync;
use storage::stores::piece_store::{places_under, PieceStore};

use crate::error::{storage_query_error, Result};
use crate::DB;

/// Brings the pieces a read found missing, from wherever the node can get them.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait BlobSupply: MaybeSendSync {
    /// Stores what `wanted` lacks, recorded as its document's.
    async fn bring(&self, wanted: &BlobFetch) -> BlobFetched;
}

/// Names the stored ranges a read wants, once the value's stored length is known.
pub trait WantedRanges: FnOnce(u64) -> Vec<Range<u64>> {}

impl<F> WantedRanges for F where F: FnOnce(u64) -> Vec<Range<u64>> {}

/// The piece list `root`, when `doc_id` has it and every piece under the ranges
/// `wanted` names for a value of that many stored bytes.
pub async fn held_list<F>(
    systemstore: &datastore::NamespaceView,
    pieces: &PieceStore,
    root: ListRoot,
    doc_id: &str,
    wanted: F,
) -> Result<BlobHeld<PieceList>>
where
    F: WantedRanges,
{
    if crate::docid::map::owns_pieces(systemstore, &root, doc_id).await? {
        return Ok(match pieces.get_list(root).await? {
            Some(list) => BlobHeld::Here(list),
            None => BlobHeld::NotHere(BlobMissing::List),
        });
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
) -> Result<BlobHeld<PieceList>>
where
    F: WantedRanges,
{
    if !pieces.fetched_list(doc_id, root).await? {
        return Ok(BlobHeld::NotHere(BlobMissing::List));
    }
    let Some(list) = pieces.get_list(root).await? else {
        return Ok(BlobHeld::NotHere(BlobMissing::List));
    };
    let places = pieces
        .unfetched(doc_id, &list, &wanted(list.total_len()))
        .await?;
    Ok(if places.is_empty() {
        BlobHeld::Here(list)
    } else {
        BlobHeld::NotHere(BlobMissing::Pieces(places))
    })
}

/// Whether `doc_id` has every piece of `root` here, by its own records.
pub(crate) async fn holds_all(
    systemstore: &datastore::NamespaceView,
    pieces: &PieceStore,
    root: ListRoot,
    doc_id: &str,
) -> query::error::Result<bool> {
    let held = held_list(systemstore, pieces, root, doc_id, |stored| {
        std::iter::once(0..stored).collect()
    })
    .await
    .map_err(|error| storage_query_error(error, "read blob"))?;
    Ok(matches!(held, BlobHeld::Here(_)))
}

/// `request`'s bytes if `request.doc_id` owns the pieces of the value's root or
/// fetched the pieces the range reads.
pub(crate) async fn owned_bytes(
    systemstore: &datastore::NamespaceView,
    pieces: &PieceStore,
    request: &BlobRequest,
) -> query::error::Result<BlobHeld<Vec<u8>>> {
    let root = request.source.root();
    let owned = crate::docid::map::owns_pieces(systemstore, &root, &request.doc_id)
        .await
        .map_err(|error| storage_query_error(error, "read blob"))?;
    if !owned {
        let held = fetched_list(pieces, root, &request.doc_id, |stored| {
            request
                .source
                .stored_ranges(request.offset, request.len, stored)
        })
        .await
        .map_err(|error| storage_query_error(error, "read blob"))?;
        if let BlobHeld::NotHere(missing) = held {
            return Ok(BlobHeld::NotHere(missing));
        }
    }
    match query::fetcher::read_blob_bytes(pieces, request.source, request.offset, request.len).await
    {
        Ok(bytes) => Ok(BlobHeld::Here(bytes)),
        Err(query::error::QueryError::Storage(error)) if error.is_missing_piece() => {
            Ok(BlobHeld::NotHere(lost(pieces, request).await?))
        }
        Err(error) => Err(error),
    }
}

/// What to fetch again when the records say the bytes are here and the store
/// lost some of them.
async fn lost(pieces: &PieceStore, request: &BlobRequest) -> query::error::Result<BlobMissing> {
    Ok(match pieces.get_list(request.source.root()).await? {
        None => BlobMissing::List,
        Some(list) => {
            let ranges =
                request
                    .source
                    .stored_ranges(request.offset, request.len, list.total_len());
            BlobMissing::Pieces(places_under(&list, &ranges))
        }
    })
}

/// [`holds_all`] against what has committed.
pub(crate) async fn committed_local(
    db: &DB,
    doc_id: &str,
    source: &query::fetcher::BlobSource,
) -> query::error::Result<bool> {
    let failed = |error| storage_query_error(error, "read blob");
    let txn = db.new_txn(true).await.map_err(failed)?;
    let result = match txn.systemstore() {
        Ok(systemstore) => holds_all(&systemstore, db.piece_store(), source.root(), doc_id).await,
        Err(error) => Err(failed(error)),
    };
    let _ = txn.discard();
    result
}

/// `request`'s bytes against what has committed, with no transaction of its own.
pub(crate) async fn committed_bytes(
    db: &DB,
    request: &BlobRequest,
) -> query::error::Result<BlobHeld<Vec<u8>>> {
    let failed = |error| storage_query_error(error, "read blob");
    let txn = db.new_txn(true).await.map_err(failed)?;
    let result = match txn.systemstore() {
        Ok(systemstore) => owned_bytes(&systemstore, db.piece_store(), request).await,
        Err(error) => Err(failed(error)),
    };
    let _ = txn.discard();
    result
}

//! What an import leaves on the node (`defra.backup.car.import.resume`).
//!
//! A completed import records its backup's trailer CID under its header CID
//! and the other way round, in one transaction once the trailer and the seek
//! table have checked out. An import of a backup whose header is recorded
//! applies nothing once its trailer matches the recorded one; an incremental
//! backup's parents are looked up by trailer CID
//! (`defra.backup.car.incremental.parent`).
//!
//! While it runs, an import marks each document and collection it creates,
//! under its backup's header CID, with the caller's identity as the mark's
//! value: the genesis before any of the document's blocks is stored, the
//! DocID once it is known, and the collection when it is activated. All
//! anonymous callers share the empty value, and a document's created mark is
//! written once: a different caller neither claims nor overwrites it. A
//! relationship is restored only on an object so marked for the same caller
//! (`defra.backup.car.import.access_control`), and a run by that caller
//! after one cut short still knows what the first run created.

use std::sync::Arc;

use cid::Cid;
use defra_core::RequestContext;

use super::run;
use crate::backup::BackupError;
use crate::DB;

/// Where a completed import's trailer CID is kept, by its header CID.
const BY_HEADER: &str = "/backup/imported/header/";
/// Where a completed import's header CID is kept, by its trailer CID.
const BY_TRAILER: &str = "/backup/imported/trailer/";
/// Where the documents an import created are marked, by header CID.
const CREATED: &str = "/backup/created/";

fn key(prefix: &str, cid: &Cid) -> Vec<u8> {
    format!("{prefix}{cid}").into_bytes()
}

/// The mark that the backup `header` created the document whose genesis is
/// `genesis`.
pub(super) fn genesis_mark(header: &Cid, genesis: &Cid) -> Vec<u8> {
    format!("{CREATED}{header}/genesis/{genesis}").into_bytes()
}

/// The mark that the backup `header` created the document `doc_id`.
pub(super) fn doc_mark(header: &Cid, doc_id: &str) -> Vec<u8> {
    format!("{CREATED}{header}/doc/{doc_id}").into_bytes()
}

/// The mark that the backup `header` created the collection `collection_id`.
pub(super) fn collection_mark(header: &Cid, collection_id: &str) -> Vec<u8> {
    format!("{CREATED}{header}/collection/{collection_id}").into_bytes()
}

/// The value a created mark carries: the identity of the import's caller,
/// empty when the caller has none. Only a later run by the same identity
/// treats what the mark names as its own creation.
pub(super) fn caller_value(caller: &RequestContext) -> Vec<u8> {
    caller.identity().unwrap_or_default().as_bytes().to_vec()
}

/// The trailer CID the backup whose header is `header` was imported whole
/// with, if it was.
pub(super) async fn imported(database: &Arc<DB>, header: &Cid) -> crate::Result<Option<Cid>> {
    let txn = database.new_txn(true).await?;
    let found = async {
        let Some(bytes) = txn.systemstore()?.get(&key(BY_HEADER, header)).await? else {
            return Ok(None);
        };
        let trailer = Cid::try_from(bytes.as_ref()).map_err(|error| {
            BackupError::Corrupt(format!(
                "the recorded import of backup {header} does not decode: {error}"
            ))
        })?;
        Ok::<_, crate::Error>(Some(trailer))
    }
    .await;
    let _ = txn.discard();
    found
}

/// Whether a backup whose trailer is `trailer` was imported whole.
pub(super) async fn imported_trailer(database: &Arc<DB>, trailer: &Cid) -> crate::Result<bool> {
    has(database, key(BY_TRAILER, trailer)).await
}

/// Whether the created mark `mark` carries a caller's value other than
/// `caller`, so `caller` must not claim or overwrite it.
pub(super) async fn held_by_other(
    database: &Arc<DB>,
    mark: &[u8],
    caller: &RequestContext,
) -> crate::Result<bool> {
    let expected = caller_value(caller);
    Ok(stored_mark(database, mark)
        .await?
        .is_some_and(|held| held.as_slice() != expected.as_slice()))
}

/// Whether the backup `header` created the document whose genesis is
/// `genesis`, for `caller`, in an earlier run of its import.
pub(super) async fn has_genesis_mark(
    database: &Arc<DB>,
    header: &Cid,
    genesis: &Cid,
    caller: &RequestContext,
) -> crate::Result<bool> {
    let key = genesis_mark(header, genesis);
    let expected = caller_value(caller);
    Ok(stored_mark(database, &key).await?.as_deref() == Some(expected.as_slice()))
}

async fn stored_mark(database: &Arc<DB>, mark: &[u8]) -> crate::Result<Option<Vec<u8>>> {
    let txn = database.new_txn(true).await?;
    let found = async {
        Ok::<_, crate::Error>(
            txn.systemstore()?
                .get(mark)
                .await?
                .map(|bytes| bytes.to_vec()),
        )
    }
    .await;
    let _ = txn.discard();
    found
}

async fn has(database: &Arc<DB>, key: Vec<u8>) -> crate::Result<bool> {
    let txn = database.new_txn(true).await?;
    let found = async { Ok::<_, crate::Error>(txn.systemstore()?.has(&key).await?) }.await;
    let _ = txn.discard();
    found
}

/// Records the backup `header` and `trailer` name as imported whole, while
/// `caller` may still import.
pub(super) async fn record(
    caller: &RequestContext,
    database: &Arc<DB>,
    header: Cid,
    trailer: Cid,
) -> crate::Result<()> {
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    database
        .transact_db(move |txn| {
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            Box::pin(async move {
                run::allowed_in(&caller, &checking, txn).await?;
                let systemstore = txn.systemstore()?;
                systemstore
                    .set(&key(BY_HEADER, &header), &trailer.to_bytes())
                    .await?;
                systemstore
                    .set(&key(BY_TRAILER, &trailer), &header.to_bytes())
                    .await?;
                Ok(())
            })
        })
        .await
}

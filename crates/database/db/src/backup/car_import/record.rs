//! What an import leaves on the node (`defra.backup.car.import.resume`).
//!
//! A completed import records its backup's trailer CID under its header CID
//! and the other way round, in one transaction once the trailer and the seek
//! table have checked out. An import of a backup whose header is recorded
//! applies nothing once its trailer matches the recorded one; an incremental
//! backup's parents are looked up by trailer CID
//! (`defra.backup.car.incremental.parent`).
//!
//! While it runs, an import marks each document it creates, under its
//! backup's header CID: the genesis before any of the document's blocks is
//! stored, the DocID once it is known. A relationship is restored only on a
//! document so marked (`defra.backup.car.import.access_control`), and a run
//! after one cut short still knows the documents the first run created.

use std::sync::Arc;

use cid::Cid;
use defra_core::RequestContext;
use storage::corekv::Store;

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

/// The trailer CID the backup whose header is `header` was imported whole
/// with, if it was.
pub(super) async fn imported<S>(database: &Arc<DB<S>>, header: &Cid) -> crate::Result<Option<Cid>>
where
    S: Store + 'static,
{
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
pub(super) async fn imported_trailer<S>(database: &Arc<DB<S>>, trailer: &Cid) -> crate::Result<bool>
where
    S: Store + 'static,
{
    has(database, key(BY_TRAILER, trailer)).await
}

/// Whether the backup `header` created the document whose genesis is
/// `genesis`, in an earlier run of its import.
pub(super) async fn has_genesis_mark<S>(
    database: &Arc<DB<S>>,
    header: &Cid,
    genesis: &Cid,
) -> crate::Result<bool>
where
    S: Store + 'static,
{
    has(database, genesis_mark(header, genesis)).await
}

async fn has<S>(database: &Arc<DB<S>>, key: Vec<u8>) -> crate::Result<bool>
where
    S: Store + 'static,
{
    let txn = database.new_txn(true).await?;
    let found = async { Ok::<_, crate::Error>(txn.systemstore()?.has(&key).await?) }.await;
    let _ = txn.discard();
    found
}

/// Records the backup `header` and `trailer` name as imported whole, while
/// `caller` may still import.
pub(super) async fn record<S>(
    caller: &RequestContext,
    database: &Arc<DB<S>>,
    header: Cid,
    trailer: Cid,
) -> crate::Result<()>
where
    S: Store + 'static,
{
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

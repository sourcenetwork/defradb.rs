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
//! relationship is restored only on an object so marked for the same caller,
//! refuses the import on one marked for another, and is accepted or skipped,
//! never written, on one no import marked
//! (`defra.backup.car.import.access_control`); a run by that caller after one
//! cut short still knows what the first run created. Only the relationships
//! it restored are recorded as the backup's, so a later file's revocations
//! never reach the node's own.

use std::sync::Arc;

use acp::ZanzibarStore;
use car::record::RelationshipState;
use cid::Cid;
use defra_core::RequestContext;

use crate::backup::BackupError;
use crate::DB;

/// Where a completed import's trailer CID is kept, by its header CID.
const BY_HEADER: &str = "/backup/imported/header/";
/// Where a completed import's header CID is kept, by its trailer CID.
const BY_TRAILER: &str = "/backup/imported/trailer/";
/// Where the documents an import created are marked, by header CID.
const CREATED: &str = "/backup/created/";
/// Where the relationships a backup held are kept, by header CID: an
/// incremental's complete set, and what its child revokes the rest of
/// (`defra.backup.car.format.state`).
const RELATIONSHIPS: &str = "/backup/relationships/";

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

/// The header CID of the backup whose trailer is `trailer`, when the node
/// imported it.
pub(super) async fn imported_header(
    database: &Arc<DB>,
    trailer: &Cid,
) -> crate::Result<Option<Cid>> {
    let txn = database.new_txn(true).await?;
    let found = async {
        let Some(bytes) = txn.systemstore()?.get(&key(BY_TRAILER, trailer)).await? else {
            return Ok(None);
        };
        let header = Cid::try_from(bytes.as_ref()).map_err(|error| {
            BackupError::Corrupt(format!(
                "the recorded import of backup {trailer} does not decode: {error}"
            ))
        })?;
        Ok::<_, crate::Error>(Some(header))
    }
    .await;
    let _ = txn.discard();
    found
}

/// The relationships the backup whose header is `header` held, as it recorded
/// them when it was imported.
pub(super) async fn relationships(
    database: &Arc<DB>,
    header: &Cid,
) -> crate::Result<Vec<RelationshipState>> {
    let prefix = format!("{RELATIONSHIPS}{header}/");
    let txn = database.new_txn(true).await?;
    let found = async {
        let systemstore = txn.systemstore()?;
        let mut iter = systemstore
            .iterator(datastore::IterOptions::new().with_prefix(prefix.into_bytes()))
            .await?;
        let mut states = Vec::new();
        while let Some(pair) = iter.next().await? {
            let state: RelationshipState =
                serde_ipld_dagcbor::from_slice(&pair.value).map_err(|error| {
                    BackupError::Corrupt(format!(
                        "a recorded relationship of backup {header} does not decode: {error}"
                    ))
                })?;
            states.push(state);
        }
        Ok::<_, crate::Error>(states)
    }
    .await;
    let _ = txn.discard();
    found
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

/// Whether a document the node holds owns the block `genesis`. A document
/// purged from a `@branchable` collection leaves its blocks merged in the
/// collection's history, but no document owns them any more, so the node
/// does not hold it (`defra.backup.car.import.populated`).
pub(super) async fn owned(database: &Arc<DB>, genesis: &Cid) -> crate::Result<bool> {
    let txn = database.new_txn(true).await?;
    let found = async {
        crate::docid::map::block_has_owners(&txn.systemstore()?, &genesis.to_string()).await
    }
    .await;
    let _ = txn.discard();
    found
}

/// Records the backup `header` and `trailer` name as imported whole, while
/// `caller` may still import, and applies `revocations`: each only while its
/// document or collection still carries this caller's created mark under
/// `header` or a file of `chain`, read in the same transaction. A purge clears
/// those marks, so a relationship the node granted on a document it purged
/// and added again is the node's own, and no file of the chain removes it
/// (`defra.backup.car.format.state`).
pub(super) async fn record(
    caller: &RequestContext,
    database: &Arc<DB>,
    header: Cid,
    trailer: Cid,
    chain: &[Cid],
    relationships: &[RelationshipState],
    revocations: &[(String, zanzibar::types::Relationship)],
) -> crate::Result<()> {
    // Held for the transaction's retries: a relationship record is small and
    // this file's set bounded by the prelude's, so one copy serves every try.
    let relationships = Arc::new(relationships.to_vec());
    // The revocations commit with the completion, so a file that ends after
    // its trailer but before its end removes nothing and records nothing
    // (`defra.backup.car.format.state`).
    let revocations = Arc::new(revocations.to_vec());
    // The mark keys an object may be under: this file's, or a chain file's.
    let headers: Arc<Vec<Cid>> = Arc::new(
        std::iter::once(header)
            .chain(chain.iter().copied())
            .collect(),
    );
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    database
        .transact_db(move |txn| {
            let relationships = Arc::clone(&relationships);
            let revocations = Arc::clone(&revocations);
            let headers = Arc::clone(&headers);
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            Box::pin(async move {
                crate::backup::allowed_in(&caller, &checking, txn).await?;
                let systemstore = txn.systemstore()?;
                systemstore
                    .set(&key(BY_HEADER, &header), &trailer.to_bytes())
                    .await?;
                systemstore
                    .set(&key(BY_TRAILER, &trailer), &header.to_bytes())
                    .await?;
                for (index, relationship) in relationships.iter().enumerate() {
                    let key = format!("{RELATIONSHIPS}{header}/{index:016x}");
                    let bytes = serde_ipld_dagcbor::to_vec(relationship).map_err(|error| {
                        crate::Error::Backup(BackupError::Corrupt(error.to_string()))
                    })?;
                    systemstore.set(key.as_bytes(), &bytes).await?;
                }
                let store = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?);
                let caller_value = caller_value(&caller);
                for (policy_id, relationship) in revocations.iter() {
                    // A collection's object is its collection ID, a
                    // document's its DocID.
                    let collection = Cid::try_from(relationship.object_id.as_str()).is_ok();
                    let marked = super::state::mark(
                        &systemstore,
                        &headers,
                        collection,
                        &relationship.object_id,
                        &caller_value,
                    )
                    .await?;
                    if !matches!(marked, super::state::Mark::Ours) {
                        continue;
                    }
                    store
                        .delete_relationship(policy_id, relationship)
                        .await
                        .map_err(|error| {
                            crate::Error::Backup(BackupError::Corrupt(error.to_string()))
                        })?;
                }
                Ok(())
            })
        })
        .await
}

//! The documents and collections an import created that await their owner
//! (`defra.backup.car.import.access_control`,
//! `proofs/tla/BackupRestorePrivate.tla`).
//!
//! A backup holds its relationships after every document, so an import
//! commits a document it creates long before that document's owner arrives,
//! and local document access control holds a document with no owner public.
//! Before the import commits a document of a collection with a policy whose
//! genesis the node has not merged, it records in the store write before
//! that merge that the document awaits its owner, and it records the same
//! for a `@branchable` collection with a policy in the write that activates
//! it: local document access control lets nobody act on an object with no
//! owner and such a record
//! (`acp::zanzibar::store::TransactionZanzibarStore::await_owner`). Whether
//! the genesis is merged is read in that write, not when the document's
//! record arrived: another run of the file may have merged the document,
//! released its records and recorded the file since, and a record written
//! after that would stay. A stopped or refused import leaves its records, so
//! what it created stays closed until a run of the file stores every
//! relationship; that run takes the records away ([`release`]) and an object
//! no relationship names, public in the backup, is public on the node.
//!
//! Each record is indexed under the backup's header, whoever's import wrote
//! it: a run of the file that stores every relationship has stored the owner
//! of each object any run of it created, since a relationship on what
//! another caller's run created refuses the import, so what is left has no
//! owner in the backup. An export refuses while any record is left
//! ([`unfinished`]): it would write those objects with no owner.

use std::sync::Arc;

use cid::Cid;
use defra_core::RequestContext;
use rapidhash::RapidHashSet;
use storage::corekv::{IterOptions, Key};
use storage::keys::blockstore::{BlockstoreKey, ToMergeIndexKey};
use zanzibar::store::ZanzibarStore;

use crate::backup::BackupError;
use crate::DB;

/// Where the records an import wrote are indexed, by header.
const AWAITED: &str = "/backup/awaited/";

/// Records released in one transaction at most.
const RELEASE_PAGE: usize = 1024;

/// A document or collection an import created, under `policy_id` and
/// `resource`, that awaits its owner: `object_id` is the DocID, with the
/// document's `genesis`, or the collection ID of a `@branchable` collection,
/// with none.
pub(super) struct Awaiting {
    pub(super) policy_id: String,
    pub(super) resource: String,
    pub(super) object_id: String,
    pub(super) genesis: Option<Cid>,
}

/// The prefix of the index entries the imports of `header` wrote.
fn prefix(header: &Cid) -> Vec<u8> {
    format!("{AWAITED}{header}/").into_bytes()
}

/// Writes, in the store write whose ACP, system and block namespaces are
/// `acpstore`, `systemstore` and `blockstore`, that each of `awaiting`
/// awaits its owner, held by the backup `header`, and indexes each under
/// `header`. A document whose genesis this write reads as merged, held
/// whole with no to-merge mark and owned by a document of the node, gets no
/// record: a run of the file merged it and wrote its own before that merge.
/// A document purged from a `@branchable` collection keeps its blocks merged
/// with no owner, and a backup holding it creates it again, so it gets one.
/// The reads join the write, so a merge of it that commits meanwhile runs
/// this write again.
pub(super) async fn write(
    acpstore: datastore::NamespaceView,
    systemstore: &datastore::NamespaceView,
    blockstore: &datastore::NamespaceView,
    header: &Cid,
    awaiting: &[Awaiting],
) -> crate::Result<()> {
    let holder = header.to_bytes();
    let store = acp::zanzibar::store::TransactionZanzibarStore::new(acpstore);
    let prefix = prefix(header);
    for object in awaiting {
        if let Some(genesis) = object.genesis {
            let merged = blockstore.has(&BlockstoreKey::new(genesis).bytes()).await?
                && !blockstore
                    .has(&ToMergeIndexKey::new(genesis).bytes())
                    .await?
                && crate::docid::map::block_has_owners(systemstore, &genesis.to_string()).await?;
            if merged {
                continue;
            }
        }
        store
            .await_owner(
                &object.policy_id,
                &object.resource,
                &object.object_id,
                &holder,
            )
            .await
            .map_err(corrupt)?;
        let mut key = prefix.clone();
        key.extend_from_slice(
            format!(
                "{}/{}/{}",
                object.policy_id, object.resource, object.object_id
            )
            .as_bytes(),
        );
        systemstore.set(&key, &[]).await?;
    }
    Ok(())
}

/// The header of a backup whose import left a record under `policy_id`,
/// read in the store whose ACP namespace is `acpstore`: an export of the
/// node then would write what that import created with no owner.
pub(crate) async fn unfinished(
    acpstore: datastore::NamespaceView,
    policy_id: &str,
) -> crate::Result<Option<Cid>> {
    let store = acp::zanzibar::store::TransactionZanzibarStore::new(acpstore);
    let Some(holder) = store.awaited_holder(policy_id).await.map_err(corrupt)? else {
        return Ok(None);
    };
    let header = Cid::try_from(holder.as_slice()).map_err(|error| {
        BackupError::Corrupt(format!(
            "an awaited-owner record's holder is not a backup header: {error}"
        ))
    })?;
    Ok(Some(header))
}

/// Releases the records the imports of `header` wrote, a page per
/// transaction that checks `caller` may still import, and answers whether
/// none is left. Called once a run of the file stored every relationship:
/// an object whose owner the file holds has it by then, and one no
/// relationship names is public in the backup. Every record of the file is
/// written before the merge of what it closes, in a write that reads that
/// merge, so none is written after this run merged what it closes, unless
/// the object was purged since and another run of the file created it
/// again: `owned` names the objects the file holds an owner for
/// (`<policy>/<resource>/<object>`), and one of them with no owner on the
/// node is that object, whose record stays for that run to release. A
/// record another backup's import wrote for the same object is its own, and
/// keeps the object closed until that import releases it.
pub(super) async fn release(
    caller: &RequestContext,
    database: &Arc<DB>,
    header: Cid,
    owned: Arc<RapidHashSet<String>>,
) -> crate::Result<bool> {
    let prefix = Arc::new(prefix(&header));
    // The records kept so far: each page reads them again from the start of
    // the range, so the last page, which reads the whole range, counts them
    // all in its own transaction.
    let mut kept = 0usize;
    loop {
        let limit = RELEASE_PAGE + kept;
        let (caller, checking, prefix, owned) = (
            caller.clone(),
            Arc::clone(database),
            Arc::clone(&prefix),
            Arc::clone(&owned),
        );
        let (read, held) = database
            .transact_db(move |txn| {
                let (caller, checking, prefix, owned) = (
                    caller.clone(),
                    Arc::clone(&checking),
                    Arc::clone(&prefix),
                    Arc::clone(&owned),
                );
                Box::pin(async move {
                    crate::backup::allowed_in(&caller, &checking, txn).await?;
                    let systemstore = txn.systemstore()?;
                    // The file's own range, validated: an entry another run
                    // of it writes there first runs the page again.
                    let opts = IterOptions::new()
                        .with_prefix(prefix.to_vec())
                        .with_keys_only(true)
                        .with_validation(true);
                    let mut iter = systemstore.iterator(opts).await?;
                    let mut keys = Vec::new();
                    while keys.len() < limit {
                        match iter.next().await.map_err(crate::Error::Storage)? {
                            Some(pair) => keys.push(pair.key.to_vec()),
                            None => break,
                        }
                    }
                    iter.close().await.map_err(crate::Error::Storage)?;
                    let store =
                        acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?);
                    let holder = header.to_bytes();
                    let mut held = 0usize;
                    for key in &keys {
                        let rest = &key[prefix.len()..];
                        let (policy_id, resource, object_id) = entry(rest)?;
                        // Read in this write: a purge that commits meanwhile
                        // runs the page again.
                        let recreated = owned.contains(&*String::from_utf8_lossy(rest))
                            && store
                                .get_relation_subjects(
                                    policy_id,
                                    resource,
                                    object_id,
                                    acp::OWNER_RELATION,
                                )
                                .await
                                .map_err(corrupt)?
                                .is_empty();
                        if recreated {
                            held += 1;
                            continue;
                        }
                        store
                            .release_owner(policy_id, resource, object_id, &holder)
                            .await
                            .map_err(corrupt)?;
                        systemstore.delete(key).await?;
                    }
                    Ok((keys.len(), held))
                })
            })
            .await?;
        kept = held;
        if read < limit {
            return Ok(kept == 0);
        }
        workers::yield_now().await;
    }
}

/// The policy, resource and object an index entry names after its prefix:
/// `<policy>/<resource>/<object>`, read from the end, since neither a
/// resource name nor a DocID or collection ID holds a `/`.
fn entry(rest: &[u8]) -> crate::Result<(&str, &str, &str)> {
    let malformed = || {
        crate::Error::Backup(BackupError::Corrupt(format!(
            "awaited-owner entry {} does not name a policy, resource and object",
            String::from_utf8_lossy(rest)
        )))
    };
    let text = std::str::from_utf8(rest).map_err(|_| malformed())?;
    let mut parts = text.rsplitn(3, '/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(object_id), Some(resource), Some(policy_id)) => Ok((policy_id, resource, object_id)),
        _ => Err(malformed()),
    }
}

fn corrupt(error: zanzibar::error::Error) -> crate::Error {
    crate::Error::Backup(BackupError::Corrupt(error.to_string()))
}

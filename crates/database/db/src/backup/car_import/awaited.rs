//! The documents and collections an import created that await their owner
//! (`defra.backup.car.import.access_control`,
//! `proofs/tla/BackupRestorePrivate.tla`).
//!
//! A backup holds its relationships after every document, so an import
//! commits a document it creates long before that document's owner arrives,
//! and local document access control holds a document with no owner public.
//! Before the import commits a document of a collection with a policy whose
//! genesis the node had not merged, it records in the store write before
//! that merge that the document awaits its owner, and it records the same
//! for a `@branchable` collection with a policy in the write that activates
//! it: local document access control lets nobody act on an object with no
//! owner and such a record
//! (`acp::zanzibar::store::TransactionZanzibarStore::await_owner`). A stopped
//! or refused import leaves its records, so what it created stays closed
//! until a run of the file stores every relationship; that run takes the
//! records away ([`release`]) and an object no relationship names, public in
//! the backup, is public on the node.
//!
//! Each record is indexed under the backup's header, whoever's import wrote
//! it: a run of the file that stores every relationship has stored the owner
//! of each object any run of it created, since a relationship on what
//! another caller's run created refuses the import, so what is left has no
//! owner in the backup.

use std::sync::Arc;

use cid::Cid;
use defra_core::RequestContext;
use storage::corekv::IterOptions;

use crate::backup::BackupError;
use crate::DB;

/// Where the records an import wrote are indexed, by header.
const AWAITED: &str = "/backup/awaited/";

/// Records released in one transaction at most.
const RELEASE_PAGE: usize = 1024;

/// A document or collection an import created, under `policy_id` and
/// `resource`, that awaits its owner: `object_id` is the DocID, or the
/// collection ID of a `@branchable` collection.
pub(super) struct Awaiting {
    pub(super) policy_id: String,
    pub(super) resource: String,
    pub(super) object_id: String,
}

/// The prefix of the index entries the imports of `header` wrote.
fn prefix(header: &Cid) -> Vec<u8> {
    format!("{AWAITED}{header}/").into_bytes()
}

/// Writes, in the store write whose ACP and system namespaces are
/// `acpstore` and `systemstore`, that each of `awaiting` awaits its owner,
/// held by the backup `header`, and indexes each under `header`. A blind
/// write of both.
pub(super) async fn write(
    acpstore: datastore::NamespaceView,
    systemstore: &datastore::NamespaceView,
    header: &Cid,
    awaiting: &[Awaiting],
) -> crate::Result<()> {
    let holder = header.to_bytes();
    let store = acp::zanzibar::store::TransactionZanzibarStore::new(acpstore);
    let prefix = prefix(header);
    for object in awaiting {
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

/// Releases every record the imports of `header` wrote, a page per
/// transaction that checks `caller` may still import. Called once a run of
/// the file stored every relationship, and by a run that finds the file
/// recorded: an object whose owner the file holds has it by then, and one no
/// relationship names is public in the backup. A record another backup's
/// import wrote for the same object is its own, and keeps the object closed
/// until that import releases it.
pub(super) async fn release(
    caller: &RequestContext,
    database: &Arc<DB>,
    header: Cid,
) -> crate::Result<()> {
    let prefix = Arc::new(prefix(&header));
    loop {
        let (caller, checking, prefix) =
            (caller.clone(), Arc::clone(database), Arc::clone(&prefix));
        let released = database
            .transact_db(move |txn| {
                let (caller, checking, prefix) =
                    (caller.clone(), Arc::clone(&checking), Arc::clone(&prefix));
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
                    while keys.len() < RELEASE_PAGE {
                        match iter.next().await.map_err(crate::Error::Storage)? {
                            Some(pair) => keys.push(pair.key.to_vec()),
                            None => break,
                        }
                    }
                    iter.close().await.map_err(crate::Error::Storage)?;
                    let store =
                        acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?);
                    let holder = header.to_bytes();
                    for key in &keys {
                        let (policy_id, resource, object_id) = entry(&key[prefix.len()..])?;
                        store
                            .release_owner(policy_id, resource, object_id, &holder)
                            .await
                            .map_err(corrupt)?;
                        systemstore.delete(key).await?;
                    }
                    Ok(keys.len())
                })
            })
            .await?;
        if released < RELEASE_PAGE {
            return Ok(());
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

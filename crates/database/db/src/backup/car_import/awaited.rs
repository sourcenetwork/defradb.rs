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
//! owner in the backup. An export writes each record left on what it covers
//! as an `awaited` state record naming its holder, and an import of that
//! export writes it again under the same holder ([`carry`]), so what the
//! unfinished import created stays closed on the importing node too, until a
//! run of the holder's file there gives it its owner.

use std::sync::Arc;

use cid::Cid;
use defra_core::RequestContext;
use rapidhash::{RapidHashMap, RapidHashSet};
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

/// The policy a collection of the file's versions is bound to, and whether
/// it is `@branchable`, so a collection object of its own.
pub(super) struct Binding {
    pub(super) collection_id: String,
    pub(super) policy: String,
    pub(super) resource: String,
    pub(super) branchable: bool,
}

/// Writes again, in one transaction that checks `caller` may still import,
/// each of `carried`, the `awaited` records of the backup whose header is
/// `header`, a file of `chain` after the files before it: the export named an
/// object that the import of the backup `holder` created on its node and that
/// still awaits its owner there. Each comes with whether this run merged it
/// as a document another caller's run marked as its own. Only an object this
/// file or its chain created here and that has no owner here is closed
/// again: one the node held keeps the access it had, and one the file gave
/// an owner needs no lock, so no other file's import can add relationships
/// to it. One another caller's import created refuses the import
/// ([`BackupError::ForeignAwaited`]), as a relationship on it does: this
/// import's release would otherwise open it. The record must name the policy
/// and resource `bindings` gives its object's collection, a collection
/// object only a `@branchable` one ([`BackupError::AwaitedPolicy`]), and a
/// document's genesis the one it was created from here
/// ([`BackupError::AwaitedGenesis`]). The record is written under `holder`,
/// and so are the object's created marks, with this caller's value, so the
/// same caller's import of the holder's file here counts the object as its
/// own, stores its owner and takes the record away. A lock stays until then:
/// a later file of the chain that no longer carries it leaves it closed.
pub(super) async fn carry(
    caller: &RequestContext,
    database: &Arc<DB>,
    header: Cid,
    chain: &[Cid],
    bindings: Arc<Vec<Binding>>,
    carried: Vec<(car::record::AwaitedState, bool)>,
) -> crate::Result<()> {
    let mut headers = Vec::with_capacity(chain.len() + 1);
    headers.push(header);
    headers.extend_from_slice(chain);
    let (headers, carried) = (Arc::new(headers), Arc::new(carried));
    let (caller, checking) = (caller.clone(), Arc::clone(database));
    database
        .transact_db(move |txn| {
            let (headers, carried) = (Arc::clone(&headers), Arc::clone(&carried));
            let (caller, checking) = (caller.clone(), Arc::clone(&checking));
            let bindings = Arc::clone(&bindings);
            Box::pin(async move {
                crate::backup::allowed_in(&caller, &checking, txn).await?;
                let systemstore = txn.systemstore()?;
                let blockstore = txn.blockstore()?;
                let store = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?);
                let value = super::record::caller_value(&caller);
                for (record, foreign) in carried.iter() {
                    let mark = |header: &Cid| match record.genesis {
                        Some(_) => super::record::doc_mark(header, &record.object),
                        None => super::record::collection_mark(header, &record.object),
                    };
                    // The file or chain file whose import created the
                    // object here, and the caller its mark names.
                    let mut created = None;
                    for header in headers.iter() {
                        if let Some(by) = systemstore.get(&mark(header)).await? {
                            created = Some((header, by.as_ref() == value.as_slice()));
                            break;
                        }
                    }
                    let by = match created {
                        Some((by, true)) => by,
                        Some((_, false)) => {
                            return Err(BackupError::ForeignAwaited(record.object.clone()).into());
                        }
                        None if *foreign => {
                            return Err(BackupError::ForeignAwaited(record.object.clone()).into());
                        }
                        None => continue,
                    };
                    let bound = |binding: &Binding| {
                        binding.policy == record.policy && binding.resource == record.resource
                    };
                    let named = match record.genesis {
                        None => bindings.iter().any(|binding| {
                            binding.branchable
                                && binding.collection_id == record.object
                                && bound(binding)
                        }),
                        Some(_) => {
                            let doc_ref =
                                crate::docid::map::get_doc_ref(&systemstore, &record.object)
                                    .await?;
                            let mut named = false;
                            if let Some(doc_ref) = doc_ref {
                                for binding in bindings.iter().filter(|binding| bound(binding)) {
                                    let short_id =
                                        crate::collection::load_persisted_collection_short_id(
                                            &systemstore,
                                            &binding.collection_id,
                                        )
                                        .await?;
                                    if short_id == Some(doc_ref.collection_short_id) {
                                        named = true;
                                        break;
                                    }
                                }
                            }
                            named
                        }
                    };
                    if !named {
                        return Err(BackupError::AwaitedPolicy(Box::new((
                            record.object.clone(),
                            record.policy.clone(),
                            record.resource.clone(),
                        )))
                        .into());
                    }
                    let owned = !store
                        .get_relation_subjects(
                            &record.policy,
                            &record.resource,
                            &record.object,
                            acp::OWNER_RELATION,
                        )
                        .await
                        .map_err(corrupt)?
                        .is_empty();
                    if owned {
                        continue;
                    }
                    let mut marks = vec![mark(&record.holder)];
                    if let Some(genesis) = record.genesis {
                        let from = systemstore
                            .get(&super::record::genesis_mark(by, &genesis))
                            .await?;
                        let created_from = from
                            .is_some_and(|from| from.as_ref() == value.as_slice())
                            && crate::docid::map::owns_block(
                                &systemstore,
                                &genesis.to_string(),
                                &record.object,
                            )
                            .await?;
                        if !created_from {
                            return Err(BackupError::AwaitedGenesis(Box::new((
                                record.object.clone(),
                                genesis,
                            )))
                            .into());
                        }
                        marks.push(super::record::genesis_mark(&record.holder, &genesis));
                    }
                    write(
                        txn.acpstore()?,
                        &systemstore,
                        &blockstore,
                        &record.holder,
                        &[Awaiting {
                            policy_id: record.policy.clone(),
                            resource: record.resource.clone(),
                            object_id: record.object.clone(),
                            genesis: None,
                        }],
                    )
                    .await?;
                    // A created mark is written once: one another import
                    // of the holder's file wrote here stays its own.
                    for mark in marks {
                        if systemstore.get(&mark).await?.is_none() {
                            systemstore.set(&mark, &value).await?;
                        }
                    }
                }
                Ok(())
            })
        })
        .await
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
/// (`<policy>/<resource>/<object>`), and `awaiting` those it carries a lock
/// on, with the locks' holders; one of them with no owner on the node, and
/// for a carried one no lock under one of its holders either, is that
/// object, whose record stays for that run to release. An entry whose
/// record a purge took away is dropped. A record another backup's import
/// wrote for the same object is its own, and keeps the object closed until
/// that import releases it.
pub(super) async fn release(
    caller: &RequestContext,
    database: &Arc<DB>,
    header: Cid,
    owned: Arc<RapidHashSet<String>>,
    awaiting: Arc<RapidHashMap<String, Vec<Cid>>>,
) -> crate::Result<bool> {
    let prefix = Arc::new(prefix(&header));
    // The records kept so far: each page reads them again from the start of
    // the range, so the last page, which reads the whole range, counts them
    // all in its own transaction.
    let mut kept = 0usize;
    loop {
        let limit = RELEASE_PAGE + kept;
        let (caller, checking, prefix, owned, awaiting) = (
            caller.clone(),
            Arc::clone(database),
            Arc::clone(&prefix),
            Arc::clone(&owned),
            Arc::clone(&awaiting),
        );
        let (read, held) = database
            .transact_db(move |txn| {
                let (caller, checking, prefix, owned, awaiting) = (
                    caller.clone(),
                    Arc::clone(&checking),
                    Arc::clone(&prefix),
                    Arc::clone(&owned),
                    Arc::clone(&awaiting),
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
                        // runs the page again. A purge took the record away
                        // with the object: the entry is all that is left.
                        if !store
                            .awaits_owner_for(policy_id, resource, object_id, &holder)
                            .await
                            .map_err(corrupt)?
                        {
                            systemstore.delete(key).await?;
                            continue;
                        }
                        let named = String::from_utf8_lossy(rest);
                        let mut carried = false;
                        for by in awaiting.get(&*named).into_iter().flatten() {
                            if !store
                                .awaits_owner_for(policy_id, resource, object_id, &by.to_bytes())
                                .await
                                .map_err(corrupt)?
                            {
                                carried = true;
                                break;
                            }
                        }
                        let recreated = (owned.contains(&*named) || carried)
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

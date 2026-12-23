//! Writing a page's vectors back, in one transaction that may run again.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use datastore::BasicTxn;
use rapidhash::RapidHashMap;
use rapidhash::RapidHashSet;
use storage::keys::chunk_embed_log;

use super::error::{Error, Result};
use super::pace::halved;
use super::plan::{Plan, Waiting};
use super::update::{build, chunk_failure, Built, Unbuilt};
use crate::collection::loader::load_collection_from_systemstore;
use crate::collection::Collection;
use crate::event::emission::FollowedParent;
use crate::index::IndexManager;
use crate::owed::Worked;

/// Writes the vectors the page got and truncates the log through the page. A
/// chunk that got none is appended again instead, so it stays owed without
/// holding back the others.
pub(super) async fn apply(txn: &mut BasicTxn, plan: &Plan) -> Result<Worked<Error>> {
    if let Some(projector) = &plan.host.projector {
        txn.set_owner_context(projector.clone());
    }
    let log = chunk_embed_log(plan.short_id);
    // Read inside the transaction, so deleting the collection commits first
    // or makes this run again and find it gone.
    let collection = load_collection_from_systemstore(&txn.systemstore(), &plan.name).await?;
    let Some(collection) =
        collection.filter(|collection| collection.resolved_root_id() == plan.short_id)
    else {
        txn.datastore()
            .truncate_log(&log, plan.first..=plan.through)
            .await?;
        return Ok(Worked {
            moved: plan.waiting.keys().copied().collect(),
            progressed: true,
            ..Worked::default()
        });
    };
    let index_manager = IndexManager::from_indexes(
        plan.short_id,
        collection.schema(),
        collection.write_indexes(),
        collection.crdts(),
    )?
    .with_vector_caches(&plan.host.vector_codes)
    .with_drains(Some(&plan.host.index_requests));
    let mut worked = Worked {
        moved: plan.done.clone(),
        ..Worked::default()
    };
    // Sorted, so the notes carried back, and the failures reported, come in
    // the same order on every run.
    let mut failed: Vec<u64> = Vec::new();
    for item in plan.failed.keys() {
        if !plan.waiting.contains_key(item) {
            failed.push(*item);
        }
    }
    failed.sort_unstable();
    for &item in &failed {
        let why = &plan.failed[&item];
        worked.failed.push((item, Error::Chunk(why.clone())));
    }
    // Each run that lost writes half as many (`proofs/tla/EmbedRace.tla`).
    let mut left = halved(plan.writes, plan.runs.fetch_add(1, Ordering::Relaxed));
    let mut untried = plan.untried.clone();
    let untried_before: RapidHashSet<u64> = untried.iter().copied().collect();
    // The parents, as the transaction that writes their chunks sees them.
    let mut parents: RapidHashMap<String, FollowedParent> = RapidHashMap::default();
    for &item in &plan.order {
        if untried_before.contains(&item) {
            continue;
        }
        // Every chunk writes blocks and index nodes, so each is a slice.
        workers::yield_now().await;
        let waiting = &plan.waiting[&item];
        // A chunk the model gave nothing is not read, so it can't conflict.
        let unwritten = waiting.vectors.iter().all(|wanted| wanted.vector.is_none());
        let written = match (unwritten, left) {
            (true, _) => None,
            (false, 0) => {
                untried.push(item);
                continue;
            }
            (false, _) => {
                left -= 1;
                write(
                    txn,
                    &collection,
                    &index_manager,
                    plan,
                    &mut parents,
                    item,
                    waiting,
                )
                .await?
            }
        };
        match written.or_else(|| plan.failed.get(&item).cloned()) {
            Some(why) => {
                worked.failed.push((item, Error::Chunk(why)));
                failed.push(item);
            }
            None => worked.moved.push(item),
        }
    }
    // An untried chunk makes the page as good as full: more may be owed behind it.
    worked.full = plan.full || !untried.is_empty();
    let carry: Vec<u64> = [untried, plan.skipped.clone(), failed].concat();
    worked.carried = !carry.is_empty();
    if worked.moved.is_empty() && !worked.full && carry.len() == plan.entries() {
        return Ok(worked);
    }
    worked.progressed = !worked.moved.is_empty() || carry.len() < plan.entries();
    let datastore = txn.datastore();
    for item in carry {
        datastore.append(&log, &item.to_be_bytes(), None).await?;
    }
    datastore
        .truncate_log(&log, plan.first..=plan.through)
        .await?;
    Ok(worked)
}

/// Writes one chunk's vectors, or returns why they could not be written. Then
/// nothing of the chunk is, and the page's others are.
async fn write(
    txn: &mut BasicTxn,
    collection: &Collection,
    index_manager: &IndexManager,
    plan: &Plan,
    parents: &mut RapidHashMap<String, FollowedParent>,
    item: u64,
    waiting: &Waiting,
) -> Result<Option<String>> {
    txn.set_savepoint()?;
    let written = async {
        let built = build(
            &txn.datastore(),
            &txn.systemstore(),
            collection,
            &plan.host,
            item,
            waiting,
        )
        .await?;
        match built {
            Built::Nothing => Ok(()),
            Built::Update(update) => {
                if !parents.contains_key(&waiting.parent) {
                    if let Some(followed) = followed(txn, collection, &waiting.parent).await? {
                        parents.insert(waiting.parent.clone(), followed);
                    }
                }
                update
                    .write(
                        txn,
                        collection,
                        index_manager,
                        &plan.host,
                        parents.get(&waiting.parent),
                    )
                    .await
            }
        }
    }
    .await;
    match written {
        Ok(()) => {
            txn.release_savepoint()?;
            Ok(None)
        }
        Err(unbuilt) => {
            let why = chunk_failure(unbuilt)?;
            txn.rollback_to_savepoint()?;
            Ok(Some(why))
        }
    }
}

/// The chunk's parent as a filtered replicator matches it, read in the
/// transaction that writes the vector, not when the page was planned.
async fn followed(
    txn: &BasicTxn,
    chunks: &Collection,
    parent: &str,
) -> std::result::Result<Option<FollowedParent>, Unbuilt> {
    let Some(source) = &chunks.schema().chunk_of else {
        return Ok(None);
    };
    let systemstore = txn.systemstore();
    let Some(collection) =
        load_collection_from_systemstore(&systemstore, &source.collection).await?
    else {
        return Ok(None);
    };
    if collection
        .schema()
        .chunked_field(&source.field_name)
        .is_none()
    {
        return Ok(None);
    }
    // The parent decides no write here, so an edit to it must not abort the vector.
    let document = match document::DocID::from_string(parent) {
        Ok(id) => match collection.resolve_doc_identity(&systemstore, &id).await? {
            Some((doc_short_id, _)) => {
                collection
                    .read_stored_hint(&txn.datastore(), doc_short_id)
                    .await?
            }
            None => None,
        },
        Err(_) => None,
    };
    Ok(Some(FollowedParent {
        collection_id: collection.collection_id().to_string(),
        document: document
            .as_ref()
            .and_then(crate::chunk::sync::json)
            .map(Arc::new),
    }))
}

//! Writing a page's vectors back, in one transaction that may run again.

use std::sync::atomic::Ordering;

use datastore::BasicTxn;
use rapidhash::RapidHashSet;
use storage::keys::chunk_embed_log;

use super::error::{Error, Result};
use super::pace::halved;
use super::plan::{Plan, Waiting};
use super::update::{build, chunk_failure, Built};
use crate::collection::loader::load_collection_from_systemstore;
use crate::collection::Collection;
use crate::index::IndexManager;
use crate::owed::Worked;

/// Writes the vectors the page got and truncates the log through the page. A
/// chunk that got none is appended again instead, so it stays owed without
/// holding back the others.
pub(super) async fn apply(txn: &mut BasicTxn, plan: &Plan) -> Result<Worked<Error>> {
    if let Some(projector) = &plan.host.projector {
        txn.set_document_projector(projector.clone());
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
        seen: u64::try_from(plan.entries()).unwrap_or(u64::MAX),
        ..Worked::default()
    };
    let mut failed: Vec<u64> = Vec::new();
    for (item, why) in &plan.failed {
        if !plan.waiting.contains_key(item) {
            worked.failed.push((*item, Error::Chunk(why.clone())));
            failed.push(*item);
        }
    }
    // Each run that lost writes half as many (`proofs/tla/EmbedRace.tla`).
    let mut left = halved(plan.writes, plan.runs.fetch_add(1, Ordering::Relaxed));
    let mut untried = plan.untried.clone();
    let untried_before: RapidHashSet<u64> = untried.iter().copied().collect();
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
                write(txn, &collection, &index_manager, plan, item, waiting).await?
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
                let parent = plan.parents.get(&waiting.parent);
                update
                    .write(txn, collection, index_manager, &plan.host, parent)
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

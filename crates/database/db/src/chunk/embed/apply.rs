//! Writing a page's vectors back, in one transaction that may run again.

use datastore::BasicTxn;
use storage::keys::chunk_embed_log;

use super::error::{Error, Result};
use super::plan::{Plan, Waiting};
use super::update::{build, chunk_failure, Built, Unbuilt};
use crate::collection::loader::load_collection_from_systemstore;
use crate::collection::Collection;
use crate::index::IndexManager;
use crate::owed::Worked;

/// Writes every vector the page got and truncates the log through the page. A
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
        full: plan.full,
        seen: u64::try_from(plan.entries()).unwrap_or(u64::MAX),
        ..Worked::default()
    };
    let mut carry = plan.skipped.clone();
    for (item, why) in &plan.failed {
        if !plan.waiting.contains_key(item) {
            worked.failed.push((*item, Error::Chunk(why.clone())));
            carry.push(*item);
        }
    }
    let mut items: Vec<u64> = plan.waiting.keys().copied().collect();
    items.sort_unstable();
    for item in items {
        // Every chunk writes blocks and index nodes, so each is a slice.
        workers::yield_now().await;
        let waiting = &plan.waiting[&item];
        // A chunk the model gave nothing is not read, so it can't conflict.
        if waiting.vectors.iter().all(|wanted| wanted.vector.is_none()) {
            let why = plan.failed.get(&item).cloned().unwrap_or_default();
            worked.failed.push((item, Error::Chunk(why)));
            carry.push(item);
            continue;
        }
        let written = write(txn, &collection, &index_manager, plan, item, waiting).await?;
        match written.or_else(|| plan.failed.get(&item).cloned()) {
            Some(why) => {
                worked.failed.push((item, Error::Chunk(why)));
                carry.push(item);
            }
            None => worked.moved.push(item),
        }
    }
    worked.carried = !carry.is_empty();
    if worked.moved.is_empty() && plan.only_renumbers(carry.len()) {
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

/// Writes one chunk's vectors, or returns why there is nothing to write.
async fn write(
    txn: &mut BasicTxn,
    collection: &Collection,
    index_manager: &IndexManager,
    plan: &Plan,
    item: u64,
    waiting: &Waiting,
) -> Result<Option<String>> {
    let built = build(
        &txn.datastore(),
        &txn.systemstore(),
        collection,
        &plan.host,
        item,
        waiting,
    )
    .await;
    let update = match built {
        Ok(Built::Update(update)) => update,
        Ok(Built::Nothing) => return Ok(None),
        Err(unbuilt) => return chunk_failure(unbuilt).map(Some),
    };
    let parent = plan.parents.get(&waiting.parent);
    match update
        .write(txn, collection, index_manager, &plan.host, parent)
        .await
    {
        Ok(()) => Ok(None),
        // Part of it may be written, so the page ends and the next one leaves it out.
        Err(unbuilt) => {
            let why = match unbuilt {
                Unbuilt::Page(error) => error.to_string(),
                unbuilt => chunk_failure(unbuilt)?,
            };
            plan.refused.insert((plan.short_id, item), why.clone());
            Err(Error::Chunk(why))
        }
    }
}

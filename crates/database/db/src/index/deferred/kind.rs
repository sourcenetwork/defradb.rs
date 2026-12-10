//! A deferred index as a kind of owed work: each index is a target, each
//! document its log owes an item.

use std::sync::Arc;

use datastore::BasicTxn;
use defra_core::thread_bounds::MaybeBoxFuture;
use lens::TransformStore;
use rapidhash::RapidHashSet;
use storage::corekv::Store;

use super::drain::{apply, plan, Plan};
use crate::database::DB;
use crate::index::error::{Error, Result};
use crate::owed::{drain_all, Drive, Driven, Kind, Page, Planned, Target, Worked};

/// The name deferred index targets carry.
pub const KIND: &str = "deferred_index";

/// The target of the index `index_id` of the collection `collection_short_id`.
pub(crate) fn target(collection_short_id: u32, index_id: u32) -> Target {
    Target {
        kind: KIND,
        collection_short_id,
        id: index_id,
    }
}

/// The deferred index kind, as the drain task drives it.
pub(crate) fn kind<S>() -> Box<dyn Drive<S>>
where
    S: Store + 'static,
{
    Box::new(Driven(Arc::new(DeferredIndex)))
}

/// Keeps every deferred index of a database up to date.
pub(crate) struct DeferredIndex;

/// A plan with what its apply needs, read before the transaction.
pub(crate) struct Applying {
    name: String,
    short_id: u32,
    index_id: u32,
    plan: Plan,
    skip: RapidHashSet<u64>,
    lens_store: Arc<dyn TransformStore>,
}

impl<S> Kind<S> for DeferredIndex
where
    S: Store + 'static,
{
    type Plan = Applying;
    type Error = Error;

    fn name(&self) -> &'static str {
        KIND
    }

    /// Every deferred index, labelled with its collection's name.
    fn targets(&self, db: &DB<S>) -> Result<Vec<(String, Target)>> {
        let mut indexes = Vec::new();
        for name in db
            .list_collections()
            .map_err(|e| Error::Other(e.to_string()))?
        {
            let Some(collection) = db
                .get_collection(&name)
                .map_err(|e| Error::Other(e.to_string()))?
            else {
                continue;
            };
            let short_id = collection.resolved_root_id();
            for index in collection.write_indexes() {
                if crdt::deferred_index(index, collection.schema(), collection.crdts()) {
                    indexes.push((name.clone(), target(short_id, index.id)));
                }
            }
        }
        Ok(indexes)
    }

    /// A short plan whose every document is skipped is carried without a transaction.
    async fn plan(
        &self,
        db: &DB<S>,
        label: &str,
        target: Target,
        page: &Page,
    ) -> Result<Planned<Applying, Error>> {
        let Some(collection) = db
            .get_collection(label)
            .map_err(|e| Error::Other(e.to_string()))?
        else {
            return Ok(Planned::Nothing);
        };
        let short_id = collection.resolved_root_id();
        let Some(plan) = plan(db, short_id, target.id, page.size).await? else {
            return Ok(Planned::Nothing);
        };
        if plan.only_renumbers(plan.docs.len())
            && plan.docs.iter().all(|doc| page.skip.contains(doc))
        {
            return Ok(Planned::Done(Worked {
                carried: true,
                ..Worked::default()
            }));
        }
        Ok(Planned::Apply(Applying {
            name: label.to_string(),
            short_id,
            index_id: target.id,
            plan,
            skip: page.skip.clone(),
            lens_store: Arc::clone(db.lens_store()),
        }))
    }

    fn apply<'t>(
        &'t self,
        txn: &'t mut BasicTxn,
        applying: &'t Applying,
    ) -> MaybeBoxFuture<'t, Result<Worked<Error>>> {
        Box::pin(async move {
            let mut worked = apply(
                txn,
                &applying.name,
                applying.short_id,
                applying.index_id,
                &applying.plan,
                &applying.skip,
                &applying.lens_store,
            )
            .await?;
            worked.full = applying.plan.full();
            Ok(worked)
        })
    }

    fn failed(&self, label: &str, target: Target, source: Error) -> Error {
        Error::DeferredDrain {
            collection: label.to_string(),
            index_id: target.id,
            source: Box::new(source),
        }
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Drains every deferred index, vector indexes included, until nothing is
    /// owed but what fails, which stays owed. Each index drains on its own, so
    /// one that fails does not stop the others; the first failure is returned.
    pub async fn drain_deferred_indexes(&self) -> Result<()> {
        let entries = drain_all(self, Arc::new(DeferredIndex)).await;
        let vectors = self.drain_deferred_vectors().await;
        entries.and(vectors)
    }
}

/// One page of the index `index_id` of the collection `name`, or `None`
/// when nothing is owed.
#[cfg(test)]
pub(crate) async fn drain_index<S>(
    db: &DB<S>,
    name: &str,
    index_id: u32,
    skip: &RapidHashSet<u64>,
    size: crate::owed::PageSize,
) -> Result<Option<Worked<Error>>>
where
    S: Store + 'static,
{
    let short_id = db
        .require_collection(name)
        .map_err(|e| Error::Other(e.to_string()))?
        .resolved_root_id();
    let page = Page {
        size,
        skip: skip.clone(),
        retried: RapidHashSet::default(),
    };
    crate::owed::run_page(
        db,
        &Arc::new(DeferredIndex),
        name,
        target(short_id, index_id),
        &page,
    )
    .await
}

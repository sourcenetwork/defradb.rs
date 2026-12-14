//! Sync query trees as a kind of owed work: each registered query is a
//! target, each document its log notes an item.

use std::sync::Arc;

use datastore::BasicTxn;
use defra_core::thread_bounds::MaybeBoxFuture;
use rapidhash::{HashMapExt, RapidHashMap};
use storage::corekv::Store;

use super::drain::{apply, plan, prepare, Plan, Work};
use super::error::{Error, Result};
use super::registry;
use crate::database::DB;
use crate::owed::{drain_all, Drive, Driven, Kind, Page, Planned, Target, Worked};

/// The name sync query targets carry.
pub const KIND: &str = "sync_tree";

/// The target of the query `query` of the collection `collection_root_id`.
pub(crate) fn target(collection_root_id: u32, query: u32) -> Target {
    Target {
        kind: KIND,
        collection_short_id: collection_root_id,
        id: query,
    }
}

/// The sync query kind, as the drain task drives it.
pub(crate) fn kind<S>() -> Box<dyn Drive<S>>
where
    S: Store + 'static,
{
    Box::new(Driven(Arc::new(SyncTrees)))
}

/// Keeps every sync query's tree current.
pub(crate) struct SyncTrees;

impl<S> Kind<S> for SyncTrees
where
    S: Store + 'static,
{
    type Plan = Plan;
    type Error = Error;

    fn name(&self) -> &'static str {
        KIND
    }

    /// Every registered query, removed ones included until their cleanup
    /// finishes, labelled with its collection's name, or with its
    /// collection's root ID once the collection is deleted.
    async fn targets(&self, db: &DB<S>) -> Result<Vec<(String, Target)>> {
        let snapshot = db.new_txn(true).await?;
        let read = async { registry::all(&snapshot.systemstore()?, false).await };
        let registries = read.await;
        let _ = snapshot.discard();
        let names = collection_names(db)?;
        let mut targets = Vec::new();
        for (collection, registry) in registries? {
            let name = names
                .get(&collection)
                .cloned()
                .unwrap_or_else(|| collection.to_string());
            for query in &registry.queries {
                targets.push((name.clone(), target(collection, query.short)));
            }
        }
        Ok(targets)
    }

    /// A log page whose every document is skipped is carried without a
    /// transaction.
    async fn plan(
        &self,
        db: &DB<S>,
        label: &str,
        target: Target,
        page: &Page,
    ) -> Result<Planned<Plan, Error>> {
        let collection = db
            .get_collection(label)?
            .filter(|collection| collection.resolved_root_id() == target.collection_short_id);
        let Some(plan) = plan(
            db,
            collection.as_ref(),
            target.collection_short_id,
            target.id,
            page.size,
            &page.skip,
        )
        .await?
        else {
            return Ok(Planned::Nothing);
        };
        if let Work::Tree(tree) = &plan.work {
            if tree.only_skipped() {
                return Ok(Planned::Done(Worked {
                    carried: true,
                    ..Worked::default()
                }));
            }
        }
        Ok(Planned::Apply(plan))
    }

    async fn prepare(&self, db: &DB<S>, plan: Plan) -> Result<Plan> {
        prepare(db, plan).await
    }

    fn apply<'t>(
        &'t self,
        txn: &'t mut BasicTxn,
        plan: &'t Plan,
    ) -> MaybeBoxFuture<'t, Result<Worked<Error>>> {
        Box::pin(apply(txn, plan))
    }

    fn failed(&self, label: &str, target: Target, source: Error) -> Error {
        Error::Drain {
            collection: label.to_string(),
            query: target.id,
            source: Box::new(source),
        }
    }
}

/// Every collection's name, by its root ID.
pub(crate) fn collection_names<S>(db: &DB<S>) -> Result<RapidHashMap<u32, String>>
where
    S: Store + 'static,
{
    let mut names = RapidHashMap::new();
    for name in db.list_collections()? {
        if let Some(collection) = db.get_collection(&name)? {
            names.insert(collection.resolved_root_id(), name);
        }
    }
    Ok(names)
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Applies every write noted for every sync query, and finishes every
    /// backfill and removal, until nothing is owed but what fails, which
    /// stays owed. The first failure is returned.
    pub async fn drain_sync_queries(&self) -> crate::Result<()> {
        drain_all(self, Arc::new(SyncTrees))
            .await
            .map_err(crate::Error::from)
    }
}

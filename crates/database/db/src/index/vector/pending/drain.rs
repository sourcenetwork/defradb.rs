//! Applying a deferred vector index's pending writes to its graph, as Go's
//! `vectorMaintenanceWriter.drainIndex` does, as a kind of owed work.
//!
//! A batch is planned on a snapshot and applied on its own transaction, which
//! reads each planned entry before deleting it. A writer that replaces an
//! entry after that read fails the batch's commit, and the retry applies the
//! newer entry, so no write is deleted unapplied. A writer that commits first
//! is simply read.

use std::sync::Arc;

use datastore::BasicTxn;
use defra_core::thread_bounds::MaybeBoxFuture;
use storage::corekv::{OnCommit, Store};

use super::backlog::{Backlog, FirstCountClaim};
use super::{count_pending, list_pending};
use crate::collection::loader::load_collection_from_systemstore;
use crate::database::DB;
use crate::index::error::{Error, Result};
use crate::index::vector::engine::diskann::CodeCaches;
use crate::index::vector::index::{VectorIndex, LIVE_EPOCH};
use crate::index::vector::store::{KvNodeStore, NodeId};
use crate::owed::{drain_all, Drive, Driven, Kind, Page, Planned, Requests, Target, Worked};

/// Entries one transaction applies. Go measured no difference from 16 to 256.
const BATCH: usize = 32;

/// The name deferred vector index targets carry.
pub const KIND: &str = "deferred_vector";

/// The target of the vector index `index_id` of the collection
/// `collection_short_id`.
pub(crate) fn target(collection_short_id: u32, index_id: u32) -> Target {
    Target {
        kind: KIND,
        collection_short_id,
        id: index_id,
    }
}

/// The deferred vector index kind, as the drain task drives it.
pub(crate) fn kind<S>() -> Box<dyn Drive<S>>
where
    S: Store + 'static,
{
    Box::new(Driven(Arc::new(DeferredVector)))
}

/// Applies the pending writes of every deferred vector index of a database.
pub(crate) struct DeferredVector;

/// A batch with what its apply needs, read before the transaction.
pub(crate) struct Applying {
    name: String,
    target: Target,
    planned: Vec<NodeId>,
    /// The backlog's count before the plan was read.
    seen: u64,
    backlog: Arc<Backlog>,
    requests: Requests,
    codes: Arc<CodeCaches>,
}

impl<S> Kind<S> for DeferredVector
where
    S: Store + 'static,
{
    type Plan = Applying;
    type Error = Error;

    fn name(&self) -> &'static str {
        KIND
    }

    /// Every deferred vector index, labelled with its collection's name.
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
                if !crdt::deferred_index(index, collection.schema(), collection.crdts())
                    && index
                        .vector()
                        .is_some_and(|vector| vector.maintenance.is_deferred())
                {
                    indexes.push((name.clone(), target(short_id, index.id)));
                }
            }
        }
        Ok(indexes)
    }

    async fn plan(
        &self,
        db: &DB<S>,
        label: &str,
        target: Target,
        _page: &Page,
    ) -> Result<Planned<Applying, Error>> {
        let requests = db.owed.requests.clone();
        let backlog = requests
            .backlogs()
            .get(target.collection_short_id, target.id);
        // The count lives in memory, so a node that opens on a backlog adds it.
        match backlog.first_count() {
            FirstCountClaim::Claimed(first_count) => {
                if let Snapshot::Count(stored) = snapshot(db, target, None).await? {
                    backlog.add(stored);
                    first_count.complete();
                }
            }
            FirstCountClaim::Initializing => return Ok(Planned::Nothing),
            FirstCountClaim::Ready => {}
        }
        // Read before the plan: writes after it may be missing from the plan,
        // so they must stay counted.
        let seen = backlog.pending();
        let Snapshot::Planned(planned) = snapshot(db, target, Some(BATCH)).await? else {
            return Ok(Planned::Nothing);
        };
        if planned.is_empty() {
            backlog.sub(seen);
            return Ok(Planned::Nothing);
        }
        Ok(Planned::Apply(Applying {
            name: label.to_string(),
            target,
            planned,
            seen,
            backlog,
            requests,
            codes: Arc::clone(&db.vector_codes),
        }))
    }

    fn apply<'t>(
        &'t self,
        txn: &'t mut BasicTxn,
        applying: &'t Applying,
    ) -> MaybeBoxFuture<'t, Result<Worked<Error>>> {
        Box::pin(async move {
            let applied = apply_attempt(
                txn,
                &applying.name,
                applying.target,
                &applying.planned,
                &applying.codes,
            )
            .await?;
            let short = applying.planned.len() < BATCH;
            let (backlog, requests, seen) = (
                Arc::clone(&applying.backlog),
                applying.requests.clone(),
                applying.seen,
            );
            let (short_id, index_id) = (applying.target.collection_short_id, applying.target.id);
            // A short batch took every write counted before its plan.
            txn.datastore()
                .on_commit(OnCommit::Sync(Box::new(move || match applied {
                    None => requests.backlogs().forget(short_id, index_id),
                    Some(_) if short => backlog.sub(seen),
                    Some(applied) => backlog.sub(applied as u64),
                })))
                .await?;
            Ok(Worked {
                progressed: applied.is_some(),
                full: applied.is_some() && !short,
                ..Worked::default()
            })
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
    /// Applies every deferred vector index's pending writes. A failing index
    /// does not stop the others; the first failure is returned.
    pub(crate) async fn drain_deferred_vectors(&self) -> Result<()> {
        drain_all(self, Arc::new(DeferredVector)).await
    }
}

/// What a fresh snapshot holds pending: every write when `limit` is `None`
/// (only counted), or the first `limit` in node order.
async fn snapshot<S>(db: &DB<S>, target: Target, limit: Option<usize>) -> Result<Snapshot>
where
    S: Store + 'static,
{
    let snapshot = db
        .new_txn(true)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
    let read = async {
        let mut view = snapshot
            .datastore()
            .map_err(|e| Error::Other(e.to_string()))?;
        let store = KvNodeStore::new(&mut view, target.collection_short_id, target.id, LIVE_EPOCH);
        match limit {
            None => Ok(Snapshot::Count(count_pending(&store).await?)),
            Some(limit) => Ok(Snapshot::Planned(
                list_pending(&store, limit)
                    .await?
                    .into_iter()
                    .map(|entry| entry.id)
                    .collect(),
            )),
        }
    };
    let read = read.await;
    let _ = snapshot.discard();
    read
}

enum Snapshot {
    Count(u64),
    Planned(Vec<NodeId>),
}

/// Applies and deletes the planned entries still pending, or `None` when the
/// index is gone or no longer deferred. Read inside the transaction, so a drop
/// commits first or makes this run again and find it gone.
async fn apply_attempt(
    txn: &mut BasicTxn,
    name: &str,
    target: Target,
    planned: &[NodeId],
    codes: &CodeCaches,
) -> Result<Option<usize>> {
    let mut datastore = txn.datastore();
    let systemstore = txn.systemstore();
    let collection = load_collection_from_systemstore(&systemstore, name)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
    let desc = collection.as_ref().and_then(|collection| {
        collection
            .write_indexes()
            .iter()
            .find(|index| index.id == target.id)
            .cloned()
    });
    let Some(desc) = desc.filter(|desc| desc.vector().is_some_and(|v| v.maintenance.is_deferred()))
    else {
        return Ok(None);
    };
    let mut index = VectorIndex::try_new(target.collection_short_id, desc)?;
    index.share_quantizer(codes);

    Ok(Some(index.apply_planned(&mut datastore, planned).await?))
}

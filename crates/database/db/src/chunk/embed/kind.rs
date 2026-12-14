//! The chunk embeddings as a kind of owed work: each embedded chunk
//! collection is a target, each chunk its log owes an item.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use datastore::BasicTxn;
use defra_core::thread_bounds::MaybeBoxFuture;
use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;
use storage::corekv::{OnCommit, Store};

use super::error::{Error, Result};
use super::gone;
use super::pace::Pace;
use super::plan::Plan;
use crate::database::DB;
use crate::owed::{drain_all, Drive, Driven, Kind, Page, Planned, Target, Worked};

/// The name chunk embedding targets carry.
pub const KIND: &str = "chunk_embedding";

/// The target that drops what deleted chunk collections owed. It asks no
/// model, and no collection has its number.
pub(crate) const GONE: Target = Target {
    kind: KIND,
    collection_short_id: 0,
    id: 1,
};

/// The target of the chunk collection `collection_short_id`.
pub(crate) fn target(collection_short_id: u32) -> Target {
    Target {
        kind: KIND,
        collection_short_id,
        id: 0,
    }
}

/// The chunk embedding kind, as the drain task drives it.
pub(crate) fn kind<S>() -> Box<dyn Drive<S>>
where
    S: Store + 'static,
{
    Box::new(Driven(Arc::new(ChunkEmbedding::default())))
}

/// Gives every chunk this node wrote its vector.
pub(crate) struct ChunkEmbedding {
    /// How fast each collection's model takes texts, by its short ID.
    paces: Arc<HopscotchMap<u32, Pace, RandomState>>,
}

impl Default for ChunkEmbedding {
    fn default() -> Self {
        Self {
            paces: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
        }
    }
}

impl ChunkEmbedding {
    pub(super) fn pace(&self, short_id: u32) -> Pace {
        self.paces.get(&short_id).unwrap_or_default()
    }
}

/// A page of either target.
pub(crate) enum Work {
    Embed(Box<Plan>),
    Forget(gone::Plan),
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Gives every chunk this node owes a vector its vector now, but those
    /// that fail, which stay owed. The first failure is returned.
    pub async fn drain_chunk_embeddings(&self) -> crate::Result<()> {
        drain_all(self, Arc::new(ChunkEmbedding::default()))
            .await
            .map_err(Into::into)
    }
}

impl<S> Kind<S> for ChunkEmbedding
where
    S: Store + 'static,
{
    type Plan = Work;
    type Error = Error;

    fn name(&self) -> &'static str {
        KIND
    }

    /// Every chunk collection with an embedding, labelled with its name.
    fn targets(&self, db: &DB<S>) -> Result<Vec<(String, Target)>> {
        let mut targets = vec![("deleted collections".to_string(), GONE)];
        for name in db.list_collections()? {
            let Some(collection) = db.get_collection(&name)? else {
                continue;
            };
            let schema = collection.schema();
            if schema.chunk_of.is_some() && !schema.vector_embeddings.is_empty() {
                let target = target(collection.resolved_root_id());
                targets.push((name, target));
            }
        }
        Ok(targets)
    }

    async fn plan(
        &self,
        db: &DB<S>,
        label: &str,
        target: Target,
        page: &Page,
    ) -> Result<Planned<Work, Error>> {
        if target == GONE {
            return Ok(match gone::plan(db, page.size.entries()).await? {
                Some(plan) => Planned::Apply(Work::Forget(plan)),
                None => Planned::Nothing,
            });
        }
        Ok(match super::plan::plan(db, label, page).await? {
            Planned::Nothing => Planned::Nothing,
            Planned::Done(worked) => Planned::Done(worked),
            Planned::Apply(plan) => Planned::Apply(Work::Embed(Box::new(plan))),
        })
    }

    async fn prepare(&self, db: &DB<S>, work: Work) -> Result<Work> {
        let Work::Embed(mut plan) = work else {
            return Ok(work);
        };
        let pace = self.pace(plan.short_id);
        let asked = super::ask::ask(db, &mut plan, pace).await;
        self.paces.insert(plan.short_id, asked.pace);
        if let Some(why) = asked.down {
            return Err(Error::Chunk(why.to_string()));
        }
        plan.writes = asked.pace.writes();
        super::rehearse::rehearse(db, &mut plan).await?;
        Ok(Work::Embed(plan))
    }

    fn apply<'t>(
        &'t self,
        txn: &'t mut BasicTxn,
        work: &'t Work,
    ) -> MaybeBoxFuture<'t, Result<Worked<Error>>> {
        match work {
            Work::Forget(plan) => Box::pin(gone::apply(txn, plan)),
            Work::Embed(plan) => {
                let run = plan.runs.load(Ordering::Relaxed);
                let pace = self.pace(plan.short_id);
                self.paces
                    .insert(plan.short_id, pace.lost(plan.writes, run));
                let (paces, short_id) = (Arc::clone(&self.paces), plan.short_id);
                let committed = pace.committed(plan.writes, run);
                let grow = OnCommit::Sync(Box::new(move || {
                    paces.insert(short_id, committed);
                }));
                Box::pin(async move {
                    txn.on_commit(grow)?;
                    super::apply::apply(txn, plan).await
                })
            }
        }
    }

    // The status shows the error under its collection already.
    fn failed(&self, _label: &str, _target: Target, source: Error) -> Error {
        source
    }
}

//! The chunk embeddings as a kind of owed work: each embedded chunk
//! collection is a target, each chunk its log owes an item.

use std::sync::Arc;

use datastore::BasicTxn;
use defra_core::thread_bounds::MaybeBoxFuture;
use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;
use storage::corekv::Store;

use super::error::{Error, Result};
use super::pace::Pace;
use super::plan::{Plan, Refused};
use crate::database::DB;
use crate::owed::{drain_all, Drive, Driven, Kind, Page, Planned, Target, Worked};

/// The name chunk embedding targets carry.
pub const KIND: &str = "chunk_embedding";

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
    paces: HopscotchMap<u32, Pace, RandomState>,
    refused: Refused,
}

impl Default for ChunkEmbedding {
    fn default() -> Self {
        Self {
            paces: HopscotchMap::with_hasher(RandomState::default()),
            refused: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
        }
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Gives every chunk this node owes a vector its vector now, but those
    /// that fail, which stay owed. The first failure is returned.
    pub async fn drain_chunk_embeddings(&self) -> Result<()> {
        drain_all(self, Arc::new(ChunkEmbedding::default())).await
    }
}

impl<S> Kind<S> for ChunkEmbedding
where
    S: Store + 'static,
{
    type Plan = Plan;
    type Error = Error;

    fn name(&self) -> &'static str {
        KIND
    }

    /// Every chunk collection with an embedding, labelled with its name.
    fn targets(&self, db: &DB<S>) -> Result<Vec<(String, Target)>> {
        let mut targets = Vec::new();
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
        _target: Target,
        page: &Page,
    ) -> Result<Planned<Plan, Error>> {
        super::plan::plan(db, label, page, &self.refused).await
    }

    async fn prepare(&self, db: &DB<S>, mut plan: Plan) -> Result<Plan> {
        plan.leave_out_refused();
        let pace = self.paces.get(&plan.short_id).unwrap_or_default();
        let asked = super::ask::ask(db, &mut plan, pace).await;
        self.paces.insert(plan.short_id, asked.pace);
        if let Some(why) = asked.down {
            return Err(Error::Chunk(why));
        }
        super::rehearse::rehearse(db, &mut plan).await?;
        Ok(plan)
    }

    fn apply<'t>(
        &'t self,
        txn: &'t mut BasicTxn,
        plan: &'t Plan,
    ) -> MaybeBoxFuture<'t, Result<Worked<Error>>> {
        Box::pin(super::apply::apply(txn, plan))
    }

    // The status shows the error under its collection already.
    fn failed(&self, _label: &str, _target: Target, source: Error) -> Error {
        source
    }
}

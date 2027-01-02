//! The chunk embeddings as a kind of owed work: each embedded chunk
//! collection is a target, each chunk its log owes an item.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use datastore::BasicTxn;
use defra_core::thread_bounds::MaybeBoxFuture;
use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;
use storage::corekv::OnCommit;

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

/// A pace and the embedding generation it measured: a model switch keeps the
/// collection's root ID, so a pace of one generation says nothing of the next.
#[derive(Clone)]
struct Measured {
    generation: Option<String>,
    pace: Pace,
}

/// How fast each collection's model takes texts, by its short ID, shared by
/// the background lanes and an explicit drain.
#[derive(Clone, Default)]
pub(crate) struct Paces(Arc<HopscotchMap<u32, Measured, RandomState>>);

impl Paces {
    fn get(&self, short_id: u32, generation: Option<&str>) -> Pace {
        self.0
            .get(&short_id)
            .filter(|measured| measured.generation.as_deref() == generation)
            .map(|measured| measured.pace)
            .unwrap_or_default()
    }

    fn insert(&self, short_id: u32, generation: Option<&str>, pace: Pace) {
        self.0.insert(
            short_id,
            Measured {
                generation: generation.map(str::to_string),
                pace,
            },
        );
    }

    fn forget(&self, short_id: u32) {
        self.0.remove(&short_id);
    }

    /// Forgets the paces of collections that are no longer targets.
    fn keep(&self, targets: &[(String, Target)]) {
        for short_id in self.0.keys().collect::<Vec<u32>>() {
            if !targets
                .iter()
                .any(|(_, target)| target.collection_short_id == short_id)
            {
                self.0.remove(&short_id);
            }
        }
    }
}

/// The chunk embedding kind, as the drain task drives it.
pub(crate) fn kind(paces: &Paces) -> Box<dyn Drive> {
    Box::new(Driven(Arc::new(ChunkEmbedding::with_paces(paces.clone()))))
}

/// Gives every chunk this node wrote its vector.
pub(crate) struct ChunkEmbedding {
    /// How fast each collection's model takes texts, by its short ID.
    paces: Paces,
}

impl Default for ChunkEmbedding {
    fn default() -> Self {
        Self::with_paces(Paces::default())
    }
}

impl ChunkEmbedding {
    fn with_paces(paces: Paces) -> Self {
        Self { paces }
    }

    pub(super) fn pace(&self, short_id: u32, generation: Option<&str>) -> Pace {
        self.paces.get(short_id, generation)
    }
}

/// A page of either target.
pub(crate) enum Work {
    Embed(Box<Plan>),
    Forget(gone::Plan),
}

impl DB {
    /// Gives every chunk this node owes a vector its vector now, but those
    /// that fail, which stay owed. The first failure is returned.
    pub async fn drain_chunk_embeddings(&self) -> crate::Result<()> {
        drain_all(
            self,
            Arc::new(ChunkEmbedding::with_paces(self.chunk_embed_paces.clone())),
        )
        .await
        .map_err(Into::into)
    }
}

impl Kind for ChunkEmbedding {
    type Plan = Work;
    type Error = Error;

    fn name(&self) -> &'static str {
        KIND
    }

    /// One collection, looked up by its root ID rather than listing them all.
    async fn target(&self, db: &DB, target: Target) -> Result<Option<String>> {
        if target == GONE {
            return Ok(Some("deleted collections".to_string()));
        }
        let Some(collection) = db.find_collection_by_root_id(target.collection_short_id) else {
            // A gone collection keeps no pace.
            self.paces.forget(target.collection_short_id);
            return Ok(None);
        };
        let schema = collection.schema();
        if schema.chunk_of.is_some() && !schema.vector_embeddings.is_empty() {
            return Ok(Some(collection.name().to_string()));
        }
        self.paces.forget(target.collection_short_id);
        Ok(None)
    }

    /// Every chunk collection with an embedding, labelled with its name.
    async fn targets(&self, db: &DB) -> Result<Vec<(String, Target)>> {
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
        self.paces.keep(&targets);
        Ok(targets)
    }

    async fn plan(
        &self,
        db: &DB,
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

    async fn prepare(&self, db: &DB, work: Work) -> Result<Work> {
        let Work::Embed(mut plan) = work else {
            return Ok(work);
        };
        let pace = self.pace(plan.short_id, plan.generation.as_deref());
        let asked = super::ask::ask(db, &mut plan, pace).await;
        self.paces
            .insert(plan.short_id, plan.generation.as_deref(), asked.pace);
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
                let pace = self.pace(plan.short_id, plan.generation.as_deref());
                self.paces.insert(
                    plan.short_id,
                    plan.generation.as_deref(),
                    pace.lost(plan.writes, run),
                );
                let paces = self.paces.clone();
                let short_id = plan.short_id;
                let generation = plan.generation.clone();
                let committed = pace.committed(plan.writes, run);
                let grow = OnCommit::Sync(Box::new(move || {
                    paces.insert(short_id, generation.as_deref(), committed);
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

#[cfg(test)]
mod tests {
    use storage::RegolithStore;

    use super::*;

    const SDL: &str = r#"type Article {
        body: String @chunk(maxChars: 64)
        body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "http://127.0.0.1:9")
    }"#;

    async fn db() -> Arc<DB> {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        db
    }

    /// A model switch keeps the collection's short ID, so the pace one model
    /// gave says nothing of the next.
    #[test]
    fn a_pace_of_another_model_is_no_pace() {
        let paces = Paces::default();
        let pace = Pace::default().lost(64, 0);
        paces.insert(7, Some("first"), pace);
        assert_eq!(paces.get(7, Some("first")), pace);
        assert_eq!(paces.get(7, Some("second")), Pace::default());
    }

    /// Listing the targets forgets the paces of collections that are no longer
    /// one, so a deleted collection or one whose embedding went keeps none.
    #[test]
    fn listing_targets_forgets_the_paces_of_others() {
        workers::block_on(async {
            let db = db().await;
            let kind = ChunkEmbedding::default();
            let short_id = db
                .require_collection("Article__body_chunk")
                .unwrap()
                .resolved_root_id();
            let pace = Pace::default().lost(64, 0);
            kind.paces.insert(short_id, None, pace);
            kind.paces.insert(short_id + 1, None, pace);
            let targets = Kind::targets(&kind, &db).await.unwrap();
            assert!(targets
                .iter()
                .any(|(_, target)| target.collection_short_id == short_id));
            assert_eq!(kind.pace(short_id, None), pace);
            assert_eq!(kind.pace(short_id + 1, None), Pace::default());
        })
        .unwrap();
    }
}

//! What one page of a chunk collection's log owes, read on a snapshot.

use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use document::{Document, NormalValue};
use query::prepared::PreparedInputMemo;
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::{VectorEmbeddingDescription, CHUNK_SOURCE_ID_FIELD};
use storage::corekv::Store;
use storage::keys::chunk_embed_log;

use super::error::{Error, Result};
use crate::collection::Collection;
use crate::database::DB;
use crate::event::emission::{FollowedParent, TxnBroadcaster};
use crate::index::vector::engine::diskann::CodeCaches;
use crate::merge::governance::LocalCommitRelease;
use crate::owed::{first_page, Page, PageSize, Planned, Requests, Worked};
use crate::remote_inputs::Embedding;
use crate::search::embedding::{embedding_input, MissingEmbeddingConfig};
use crate::txn::DbTxn;

/// The most chunks one page embeds: what one transaction writes, and what a
/// crash asks the model for again.
const MOST: usize = super::pace::LARGEST;

/// How many entries the plan reads before it lets the core's other tasks run.
const YIELD_EVERY: u32 = 256;

/// One page: what the snapshot owed, and what [`super::ask`] got for it.
pub(crate) struct Plan {
    pub(crate) name: String,
    pub(crate) short_id: u32,
    pub(crate) first: u64,
    pub(crate) through: u64,
    /// Whether more may be owed behind the page.
    pub(crate) full: bool,
    /// Chunks that are gone or hold their vector, so owe nothing.
    pub(crate) done: Vec<u64>,
    /// Chunks whose last try failed, carried untried until the retry.
    pub(crate) skipped: Vec<u64>,
    pub(crate) waiting: RapidHashMap<u64, Waiting>,
    /// The chunks of `waiting`, oldest note first.
    pub(crate) order: Vec<u64>,
    /// The chunks of `order` that failed before: they are asked after the others.
    pub(crate) retried: RapidHashSet<u64>,
    /// Those the page did not get to ask for. They stay ahead of the failed.
    pub(crate) untried: Vec<u64>,
    /// How many chunks the first run of the transaction writes.
    pub(crate) writes: usize,
    /// How many times the transaction ran.
    pub(crate) runs: AtomicU32,
    /// Why the chunks that got no vector got none.
    pub(crate) failed: RapidHashMap<u64, String>,
    /// The parents, by docID, as a filtered replicator decides their chunks.
    pub(crate) parents: RapidHashMap<String, FollowedParent>,
    pub(crate) host: Host,
}

/// A chunk that waits for its vectors.
pub(crate) struct Waiting {
    pub(crate) parent: String,
    pub(crate) vectors: Vec<Wanted>,
}

/// One vector of a chunk: what to ask the model, and what it answered.
pub(crate) struct Wanted {
    pub(crate) field: String,
    pub(crate) ask: Embedding,
    pub(crate) vector: Option<Arc<[f64]>>,
}

/// What the write-back needs from the database, taken before its transaction.
pub(crate) struct Host {
    pub(crate) context: defra_core::RequestContext,
    /// The keys and signatures the write-back uses, fetched before it.
    pub(crate) memo: PreparedInputMemo,
    pub(crate) kms: Option<Arc<dyn kms::KmsService>>,
    pub(crate) projector: Option<Arc<crate::document_projection::BoundProjection>>,
    pub(crate) bus: Option<Arc<dyn events::Bus>>,
    pub(crate) broadcaster: Option<Arc<dyn TxnBroadcaster>>,
    pub(crate) release: Option<Arc<dyn LocalCommitRelease>>,
    pub(crate) vector_codes: Arc<CodeCaches>,
    pub(crate) index_requests: Requests,
}

impl Host {
    /// A host that does nothing, for a page only the order of its chunks is
    /// wanted of.
    #[cfg(test)]
    fn default() -> Self {
        Self {
            context: defra_core::RequestContext::default(),
            memo: PreparedInputMemo::default(),
            kms: None,
            projector: None,
            bus: None,
            broadcaster: None,
            release: None,
            vector_codes: Arc::default(),
            index_requests: Requests::default(),
        }
    }

    fn of<S>(db: &DB<S>) -> Result<Self>
    where
        S: Store + 'static,
    {
        Ok(Self {
            context: db.background_context()?,
            memo: PreparedInputMemo::default(),
            kms: db.kms(),
            projector: db.document_projector().cloned(),
            bus: db.event_bus().cloned(),
            broadcaster: db.txn_broadcaster(),
            release: db.local_commit_release().cloned(),
            vector_codes: Arc::clone(&db.vector_codes),
            index_requests: db.owed.requests.clone(),
        })
    }
}

impl Plan {
    fn new(name: &str, short_id: u32, host: Host) -> Self {
        Self {
            name: name.to_string(),
            short_id,
            first: 0,
            through: 0,
            full: false,
            done: Vec::new(),
            skipped: Vec::new(),
            waiting: RapidHashMap::default(),
            order: Vec::new(),
            retried: RapidHashSet::default(),
            untried: Vec::new(),
            writes: MOST,
            runs: AtomicU32::new(0),
            failed: RapidHashMap::default(),
            parents: RapidHashMap::default(),
            host,
        }
    }

    /// Leaves `item` owed without its vectors, for the reason `why`.
    pub(crate) fn give_up(&mut self, item: u64, why: String) {
        if let Some(waiting) = self.waiting.get_mut(&item) {
            for wanted in &mut waiting.vectors {
                wanted.vector = None;
            }
        }
        self.failed.insert(item, why);
    }

    /// Positions are dense from the head, so this is how many entries it takes.
    pub(crate) fn entries(&self) -> usize {
        usize::try_from(self.through - self.first + 1).unwrap_or(usize::MAX)
    }

    /// Whether carrying `carried` chunks would only renumber the page's
    /// entries. A full page is still carried, so those behind it come forward.
    pub(crate) fn only_renumbers(&self, carried: usize) -> bool {
        carried == self.entries() && !self.full
    }
}

/// A page of `order` with `retried` among them, for the order its chunks are
/// asked in.
#[cfg(test)]
pub(super) fn test_plan(order: &[u64], retried: &[u64]) -> Plan {
    Plan {
        name: "Article__body_chunk".into(),
        short_id: 1,
        first: 0,
        through: 0,
        full: false,
        done: Vec::new(),
        skipped: Vec::new(),
        waiting: RapidHashMap::default(),
        order: order.to_vec(),
        retried: retried.iter().copied().collect(),
        untried: Vec::new(),
        writes: MOST,
        runs: AtomicU32::new(0),
        failed: RapidHashMap::default(),
        parents: RapidHashMap::default(),
        host: Host::default(),
    }
}

pub(super) async fn plan<S>(db: &DB<S>, name: &str, page: &Page) -> Result<Planned<Plan, Error>>
where
    S: Store + 'static,
{
    let Some(collection) = db.get_collection(name)? else {
        return Ok(Planned::Nothing);
    };
    let snapshot = db.new_txn(true).await?;
    let read = read(db, &snapshot, name, &collection, page).await;
    let _ = snapshot.discard();
    let Some(plan) = read? else {
        return Ok(Planned::Nothing);
    };
    if plan.waiting.is_empty() && plan.failed.is_empty() && plan.only_renumbers(plan.skipped.len())
    {
        return Ok(Planned::Done(Worked {
            carried: true,
            ..Worked::default()
        }));
    }
    Ok(Planned::Apply(plan))
}

async fn read<S>(
    db: &DB<S>,
    snapshot: &DbTxn<S>,
    name: &str,
    collection: &Collection,
    page: &Page,
) -> Result<Option<Plan>>
where
    S: Store + 'static,
{
    let short_id = collection.resolved_root_id();
    let datastore = snapshot.datastore()?;
    // The notes the page only carries do not use it up, so those behind them are reached.
    let size = (page.size.entries() + page.skip.len()).min(PageSize::LARGEST);
    let entries = first_page(&datastore, &chunk_embed_log(short_id), size).await?;
    let Some((first, _)) = entries.first() else {
        return Ok(None);
    };
    let mut plan = Plan::new(name, short_id, Host::of(db)?);
    plan.first = *first;
    plan.full = entries.len() >= size;
    let mut seen = RapidHashSet::default();
    let mut budget = workers::Budget::new(YIELD_EVERY);
    for (position, item) in entries {
        if plan.waiting.len() + plan.failed.len() >= MOST {
            plan.full = true;
            break;
        }
        plan.through = position;
        budget.spend(1).await;
        if !seen.insert(item) {
            continue;
        }
        if page.skip.contains(&item) {
            plan.skipped.push(item);
            continue;
        }
        let chunk = collection.read_stored_hint(&datastore, item).await?;
        let missing = chunk
            .as_ref()
            .map(|chunk| without_vector(collection, chunk));
        match (chunk, missing) {
            (Some(chunk), Some(missing)) if !missing.is_empty() => {
                owes(db, snapshot, collection, &mut plan, item, &chunk, &missing).await?;
                // Only a chunk the plan waits for is asked, so only it can be retried.
                if page.retried.contains(&item) && plan.waiting.contains_key(&item) {
                    plan.retried.insert(item);
                }
            }
            _ => plan.done.push(item),
        }
    }
    Ok(Some(plan))
}

/// The embeddings `chunk` holds no vector for.
pub(super) fn without_vector<'a>(
    collection: &'a Collection,
    chunk: &Document,
) -> Vec<&'a VectorEmbeddingDescription> {
    collection
        .schema()
        .vector_embeddings
        .iter()
        .filter(|embedding| {
            matches!(
                chunk.get(&embedding.field_name),
                None | Some(NormalValue::Null)
            )
        })
        .collect()
}

async fn owes<S>(
    db: &DB<S>,
    snapshot: &DbTxn<S>,
    collection: &Collection,
    plan: &mut Plan,
    item: u64,
    chunk: &Document,
    missing: &[&VectorEmbeddingDescription],
) -> Result<()>
where
    S: Store + 'static,
{
    let config = db.options().embedding_config();
    let mut vectors = Vec::with_capacity(missing.len());
    for embedding in missing {
        match embedding_input(embedding, chunk, &config) {
            Ok(input) => vectors.push(Wanted {
                field: embedding.field_name.clone(),
                ask: Embedding::new(input),
                vector: None,
            }),
            Err(unset) => {
                let unset = match unset {
                    MissingEmbeddingConfig::Url => "URL",
                    MissingEmbeddingConfig::Model => "model",
                };
                let why = format!(
                    "a chunk embedding needs a {unset}: set it on the @embedding or in the node's embedding config. Field: {}.{}",
                    collection.name(),
                    embedding.field_name
                );
                plan.failed.insert(item, why);
                return Ok(());
            }
        }
    }
    let parent = chunk
        .get(CHUNK_SOURCE_ID_FIELD)
        .and_then(NormalValue::as_str)
        .unwrap_or_default()
        .to_string();
    if !plan.parents.contains_key(&parent) {
        if let Some(followed) = followed(db, snapshot, collection, &parent).await? {
            plan.parents.insert(parent.clone(), followed);
        }
    }
    plan.waiting.insert(item, Waiting { parent, vectors });
    plan.order.push(item);
    Ok(())
}

/// The chunk's parent as a filtered replicator matches it.
async fn followed<S>(
    db: &DB<S>,
    snapshot: &DbTxn<S>,
    chunks: &Collection,
    parent: &str,
) -> Result<Option<FollowedParent>>
where
    S: Store + 'static,
{
    let Some(collection) = crate::chunk::access::parent_collection(db, chunks.schema())? else {
        return Ok(None);
    };
    let document = match document::DocID::from_string(parent) {
        Ok(id) => {
            collection
                .get_by_doc_id(&snapshot.datastore()?, &snapshot.systemstore()?, &id)
                .await?
        }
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

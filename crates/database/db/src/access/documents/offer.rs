//! Offering documents again to the replicators of their collection when the
//! log changes in a way that owes them a judgement
//! (`defra.acp.exchange.reoffer`): each head is pushed as a new head is, so
//! `share` decides every push afresh, and a push it refuses leaves nothing
//! owed. The offer is made before the judgement counts as done, so a node
//! that stops in between offers again when it next drains.

use std::sync::Arc;

use storage::corekv::Store;

use crate::collection::Collection;
use crate::database::DB;
use crate::merge::push_docs_common::load_latest_composite_head_cids;
use crate::merge::push_docs_creator::resolve_push_creator;
use crate::merge::OfferedHead;

/// The documents of `docs` (short IDs of collection `name`) whose offer did
/// not go out, each owed again: P2P has not started while the collection
/// has replicators, or an offer could not be made durable.
pub(crate) async fn offer_again<S>(db: &DB<S>, name: &str, docs: &[u64]) -> Vec<u64>
where
    S: Store + 'static,
{
    let heads = match heads_to_offer(db, name, docs).await {
        Ok(heads) => heads,
        Err(error) => {
            tracing::warn!(collection = name, %error, "documents not offered again; still owed");
            return docs.to_vec();
        }
    };
    if heads.is_empty() {
        return Vec::new();
    }
    let Some(sink) = db.head_offer() else {
        return owners(&heads);
    };
    let send = move || async move {
        let mut failed = Vec::new();
        for (doc, head) in heads {
            let doc_id = head.doc_id.clone();
            if let Err(error) = sink.offer(head).await {
                tracing::warn!(%doc_id, %error, "document not offered again; still owed");
                failed.push(doc);
            }
        }
        failed
    };
    let failed = match db.network() {
        Ok(network) => network.hand_off(send).await,
        Err(_) => Some(send().await),
    };
    let mut failed = failed.unwrap_or_else(|| docs.to_vec());
    failed.sort_unstable();
    failed.dedup();
    failed
}

fn owners(heads: &[(u64, OfferedHead)]) -> Vec<u64> {
    let mut owners: Vec<u64> = heads.iter().map(|(doc, _)| *doc).collect();
    owners.sort_unstable();
    owners.dedup();
    owners
}

/// The heads of `docs`, and of their chunks, that some replicator of their
/// collection has not acknowledged, each with the document it is offered
/// for.
async fn heads_to_offer<S>(
    db: &DB<S>,
    name: &str,
    docs: &[u64],
) -> crate::Result<Vec<(u64, OfferedHead)>>
where
    S: Store + 'static,
{
    let Some(collection) = db.get_collection(name)? else {
        return Ok(Vec::new());
    };
    let replicators = Replicators::of(db).await?;
    if replicators.is_empty() {
        return Ok(Vec::new());
    }
    let txn = db.new_txn(true).await?;
    let found = async {
        let chunks = crate::chunk::purge::collections(&txn, &collection).await?;
        let systemstore = txn.systemstore()?;
        let mut heads = Vec::new();
        for &doc in docs {
            let Some(doc_id) = crate::docid::map::get_doc_id(&systemstore, doc).await? else {
                continue;
            };
            let offering = Offering {
                db,
                txn: &txn,
                replicators: &replicators,
                owner: doc,
            };
            offering
                .document(&collection, doc, &doc_id, &mut heads)
                .await?;
            for chunks_col in &chunks {
                for chunk in
                    crate::chunk::purge::doc_ids(&txn, chunks_col, std::slice::from_ref(&doc_id))
                        .await?
                {
                    let chunk = chunk.to_string();
                    let Some(chunk_ref) =
                        crate::docid::map::get_doc_ref(&systemstore, &chunk).await?
                    else {
                        continue;
                    };
                    offering
                        .document(chunks_col, chunk_ref.doc_short_id, &chunk, &mut heads)
                        .await?;
                }
            }
        }
        crate::Result::Ok(heads)
    }
    .await;
    let _ = txn.discard();
    found
}

/// The replicators the node holds, by peer and the collections each takes.
struct Replicators(Vec<p2p::ReplicatorInfo>);

impl Replicators {
    async fn of<S>(db: &DB<S>) -> crate::Result<Self>
    where
        S: Store + 'static,
    {
        let listed = db.peerstore().list_replicators().await?;
        Ok(Self(
            listed
                .iter()
                .filter_map(|(_, bytes)| p2p::ReplicatorInfo::from_bytes(bytes).ok())
                .collect(),
        ))
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn of_collection<'r>(&'r self, collection_id: &'r str) -> impl Iterator<Item = &'r str> {
        self.0
            .iter()
            .filter(move |info| info.collections.iter().any(|id| id == collection_id))
            .map(|info| info.peer_id_str())
    }
}

/// Collecting the heads one judged document owes its replicators.
struct Offering<'o, S>
where
    S: Store + 'static,
{
    db: &'o DB<S>,
    txn: &'o crate::txn::DbTxn<S>,
    replicators: &'o Replicators,
    /// The judged document the heads are offered for.
    owner: u64,
}

impl<S> Offering<'_, S>
where
    S: Store + 'static,
{
    /// Add the current heads of `doc_id` to `heads` unless every replicator
    /// of `collection` acknowledged exactly those.
    async fn document(
        &self,
        collection: &Collection,
        doc_short_id: u64,
        doc_id: &str,
        heads: &mut Vec<(u64, OfferedHead)>,
    ) -> crate::Result<()> {
        let peers: Vec<&str> = self
            .replicators
            .of_collection(collection.collection_id())
            .collect();
        if peers.is_empty() {
            return Ok(());
        }
        let headstore = self.txn.headstore()?;
        let blockstore = self.txn.blockstore()?;
        let cids = load_latest_composite_head_cids(&headstore, &blockstore, doc_short_id).await;
        if cids.is_empty() {
            return Ok(());
        }
        let mut current: Vec<String> = cids.iter().map(ToString::to_string).collect();
        current.sort_unstable();
        let peerstore = self.db.peerstore();
        let mut all_hold = true;
        for peer in peers {
            if peerstore
                .acknowledged_heads(peer, doc_id, false)
                .await?
                .as_ref()
                != Some(&current)
            {
                all_hold = false;
                break;
            }
        }
        if all_hold {
            return Ok(());
        }
        let creator = resolve_push_creator(
            self.db.document_acp().map(Arc::as_ref),
            collection,
            doc_id,
            "",
        )
        .await;
        for cid in cids {
            let Some(block) = blockstore.get(&cid.to_bytes()).await? else {
                continue;
            };
            heads.push((
                self.owner,
                OfferedHead {
                    cid,
                    block,
                    doc_id: doc_id.to_owned(),
                    collection_id: collection.collection_id().to_owned(),
                    creator: (!creator.is_empty()).then(|| creator.clone()),
                },
            ));
        }
        Ok(())
    }
}

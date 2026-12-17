//! Blocks carried from one node to another with no transport: what block
//! sync would fetch for a root, and taking it in through the entry points the
//! P2P receive path uses, so it is verified, judged, held back or refused as
//! a block that arrived over the network is.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use cid::Cid;
use defra_core::merge::{BlockMetadata, MergeHandler as _, MergeOutcome};
use defra_core::{Block, CrdtDelta};
use rapidhash::{HashSetExt, RapidHashSet};
use storage::corekv::Store;

use crate::database::DB;
use crate::merge::merge_handler::DbMergeHandler;
use crate::merge::schema_history::{merge_schema_history, SchemaHistoryError};

/// Why carried blocks could not be gathered or taken in.
#[derive(Debug, thiserror::Error)]
pub enum CarryError {
    #[error("the heads of document {doc_id} could not be read: {reason}")]
    Heads { doc_id: String, reason: String },
    #[error("block {cid} could not be read: {reason}")]
    Read { cid: Box<Cid>, reason: String },
    #[error("carried block {cid} is not the block its CID names")]
    Forged { cid: Box<Cid> },
    #[error("carried block {cid} could not be stored: {reason}")]
    Store { cid: Box<Cid>, reason: String },
    #[error("carried block {cid} could not be merged: {reason}")]
    Merge { cid: Box<Cid>, reason: String },
    #[error(transparent)]
    SchemaHistory(#[from] Box<SchemaHistoryError>),
}

/// One block as its CID names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarriedBlock {
    pub cid: Cid,
    pub data: Vec<u8>,
}

/// Roots and every block they link to that the sender holds, as block sync
/// fetches them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CarriedDag {
    pub roots: Vec<Cid>,
    pub blocks: Vec<CarriedBlock>,
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// The heads of `doc_id` and every block they link to that this node
    /// holds; empty when it holds none of the document.
    pub async fn document_dag(self: &Arc<Self>, doc_id: &str) -> Result<CarriedDag, CarryError> {
        let heads = crate::merge::load_document_head_blocks(self, doc_id)
            .await
            .map_err(|error| CarryError::Heads {
                doc_id: doc_id.to_owned(),
                reason: error.to_string(),
            })?;
        let roots: Vec<Cid> = heads.into_iter().map(|(cid, _)| cid).collect();
        self.dag_from(roots).await
    }

    /// The IDs of the documents of `collection` this node holds a state of,
    /// deleted ones included.
    pub async fn held_document_ids(&self, collection: &str) -> crate::Result<Vec<String>> {
        let Some(collection) = self.get_collection(collection)? else {
            return Err(crate::Error::CollectionNotFound(collection.to_owned()));
        };
        let txn = self.new_txn(true).await?;
        let rows = async {
            collection
                .get_all_with_datastore_short_ids(&txn.datastore()?, &txn.systemstore()?, true)
                .await
        }
        .await;
        let _ = txn.discard();
        let mut ids: Vec<String> = rows?
            .into_iter()
            .filter_map(|(_, doc, _)| doc.id().map(ToString::to_string))
            .collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    /// The collection version `version`'s definition block and every block
    /// it links to that this node holds: the definitions it follows and
    /// their fields.
    pub async fn definition_dag(&self, version: Cid) -> Result<CarriedDag, CarryError> {
        self.dag_from(vec![version]).await
    }

    /// `roots` and what they link to, as block sync walks links: every
    /// DAG-CBOR link but a block's encryption link. A link this node does not
    /// hold is left out, as a peer serves only what it holds.
    async fn dag_from(&self, roots: Vec<Cid>) -> Result<CarriedDag, CarryError> {
        let txn = self.new_txn(true).await.map_err(|error| CarryError::Read {
            cid: Box::new(roots.first().copied().unwrap_or_default()),
            reason: error.to_string(),
        })?;
        let walked = async {
            let blockstore = txn.blockstore().map_err(|error| CarryError::Read {
                cid: Box::new(roots.first().copied().unwrap_or_default()),
                reason: error.to_string(),
            })?;
            let mut seen = RapidHashSet::new();
            let mut queue: VecDeque<Cid> = roots.iter().copied().collect();
            let mut blocks = Vec::new();
            while let Some(cid) = queue.pop_front() {
                if !seen.insert(cid) {
                    continue;
                }
                let read = |error: String| CarryError::Read {
                    cid: Box::new(cid),
                    reason: error,
                };
                let Some(data) = blockstore
                    .get(&cid.to_bytes())
                    .await
                    .map_err(|error| read(error.to_string()))?
                else {
                    continue;
                };
                queue.extend(
                    p2p::sync::extract_ipld_links(&data)
                        .map_err(|error| read(error.to_string()))?,
                );
                blocks.push(CarriedBlock {
                    cid,
                    data: data.to_vec(),
                });
            }
            Ok(CarriedDag {
                roots: roots.clone(),
                blocks,
            })
        }
        .await;
        let _ = txn.discard();
        walked
    }
}

/// What taking in one carried composite did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarriedMerge {
    pub cid: Cid,
    pub outcome: MergeOutcome,
}

impl<S, B> DbMergeHandler<S, B>
where
    S: Store + 'static,
    B: blockstore::Blockstore + 'static,
{
    /// Store `dag`'s blocks, as block sync stores what it fetched, checking
    /// each is the block its CID names.
    async fn store_carried(&self, dag: &CarriedDag) -> Result<(), CarryError> {
        for block in &dag.blocks {
            let actual = defra_core::block::generate_cid_from_bytes(&block.data).map_err(|_| {
                CarryError::Forged {
                    cid: Box::new(block.cid),
                }
            })?;
            if actual != block.cid {
                return Err(CarryError::Forged {
                    cid: Box::new(block.cid),
                });
            }
            self.blockstore
                .put(&block.cid, &block.data)
                .await
                .map_err(|error| CarryError::Store {
                    cid: Box::new(block.cid),
                    reason: error.to_string(),
                })?;
        }
        Ok(())
    }

    /// Take in the carried blocks of document `doc_id` of the collection
    /// `collection_id`, sent by `sender` from a node that names `creator` as
    /// its creator: every composite is merged, parents first, as a block a
    /// replicator pushed, and marked merged when the replication loop would
    /// mark it.
    pub async fn receive_document_dag(
        &self,
        dag: &CarriedDag,
        doc_id: &str,
        collection_id: &str,
        creator: &str,
        sender: Option<&str>,
    ) -> Result<Vec<CarriedMerge>, CarryError> {
        self.store_carried(dag).await?;
        let mut merges = Vec::new();
        for (cid, data) in composites_parents_first(dag) {
            let metadata = BlockMetadata::normal(doc_id, collection_id, creator, sender, true);
            let outcome = loop {
                let outcome = self
                    .handle_block(&cid, data, metadata.clone())
                    .await
                    .map_err(|error| CarryError::Merge {
                        cid: Box::new(cid),
                        reason: error.to_string(),
                    })?;
                if outcome != MergeOutcome::Yielded {
                    break outcome;
                }
            };
            let discharged = match &outcome {
                MergeOutcome::Merged => true,
                MergeOutcome::Skipped { terminal, .. } => *terminal,
                _ => false,
            };
            if discharged {
                self.blockstore
                    .mark_as_merged(&cid)
                    .await
                    .map_err(|error| CarryError::Store {
                        cid: Box::new(cid),
                        reason: error.to_string(),
                    })?;
            }
            merges.push(CarriedMerge { cid, outcome });
        }
        Ok(merges)
    }

    /// Take in a carried collection version: its blocks are stored and its
    /// definitions applied from the oldest, as a version synced from a peer.
    pub async fn receive_definition_dag(&self, dag: &CarriedDag) -> Result<(), CarryError> {
        self.store_carried(dag).await?;
        for root in &dag.roots {
            merge_schema_history(*root, self.blockstore.as_ref(), self)
                .await
                .map_err(Box::new)?;
        }
        Ok(())
    }
}

/// The composites among `dag`'s blocks, each after the ones it names as
/// heads, ties in CID order.
fn composites_parents_first(dag: &CarriedDag) -> Vec<(Cid, &[u8])> {
    let mut parents: BTreeMap<Cid, (Vec<Cid>, &[u8])> = BTreeMap::new();
    for block in &dag.blocks {
        let Ok(decoded) = Block::from_dag_cbor(&block.data) else {
            continue;
        };
        if matches!(decoded.delta, CrdtDelta::Composite(_)) {
            parents.insert(
                block.cid,
                (decoded.heads.unwrap_or_default(), block.data.as_slice()),
            );
        }
    }
    let mut placed = BTreeSet::new();
    let mut ordered = Vec::with_capacity(parents.len());
    while ordered.len() < parents.len() {
        let ready: Vec<Cid> = parents
            .iter()
            .filter(|(cid, (heads, _))| {
                !placed.contains(*cid)
                    && heads
                        .iter()
                        .all(|head| placed.contains(head) || !parents.contains_key(head))
            })
            .map(|(cid, _)| *cid)
            .collect();
        if ready.is_empty() {
            break;
        }
        for cid in ready {
            placed.insert(cid);
            ordered.push((cid, parents[&cid].1));
        }
    }
    ordered
}

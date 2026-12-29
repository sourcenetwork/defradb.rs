//! The responder: answers a view pull with the definition this node serves
//! (`defra.view.sync.pull.answer_definition`), and serves the nodes of that
//! answer's tree and the definition's view blocks.

use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use defra_pinc::prolly_pull::{node_cid, node_hash, NodeSource, TreeSource};
use p2p::message::{ViewPullAnswer, ViewPullRequest};
use p2p::transport::PeerId;
use prolly::{Hash, MemStore};
use views::tree::TreeNodes;
use workers::Target;

use super::ViewPullExchange;

/// Answers view pulls from the database.
pub struct ViewPullSource {
    db: Arc<db::DB>,
}

impl ViewPullSource {
    /// A source answering from `db`.
    pub fn new(db: Arc<db::DB>) -> Self {
        Self { db }
    }
}

/// The nodes of one answered tree, and the view blocks of its definition.
pub struct ViewPullNodes {
    db: Arc<db::DB>,
    definition: Cid,
    memory: Option<MemStore>,
}

fn failed<E>(what: &str, error: E) -> defra_pinc::Error
where
    E: std::fmt::Display,
{
    p2p::Error::Transport(format!("view pull: {what}: {error}")).into()
}

#[async_trait]
impl TreeSource for ViewPullSource {
    type Exchange = ViewPullExchange;
    type Nodes = ViewPullNodes;

    async fn answer(
        &self,
        _peer: &PeerId,
        request: &ViewPullRequest,
    ) -> defra_pinc::Result<(ViewPullAnswer, Option<ViewPullNodes>)> {
        let db = Arc::clone(&self.db);
        let pool = db.pool().cloned();
        let collection = request.view.collection.clone();
        let answer = workers::run_on(pool.as_ref(), Target::LeastLoaded, move || async move {
            db.view_pull_answer(&collection).await
        })
        .await
        .map_err(|error| failed("reading the served tree", error))?
        .map_err(|error| failed("reading the served tree", error))?;
        let Some((_, answer)) = answer else {
            return Ok((ViewPullAnswer::none(), None));
        };
        let memory = match answer.tree.nodes {
            TreeNodes::Persisted => None,
            TreeNodes::Memory(store) => Some(store),
        };
        Ok((
            ViewPullAnswer::serving(
                answer.tree.root.as_ref().map(node_cid),
                answer.definition,
                answer.count,
            ),
            Some(ViewPullNodes {
                db: Arc::clone(&self.db),
                definition: answer.definition,
                memory,
            }),
        ))
    }
}

impl ViewPullNodes {
    /// The encodings of the nodes `hashes` names: from memory for a tree
    /// built for the pull, else from the prolly-node store in one read.
    async fn nodes(&self, hashes: Vec<Hash>) -> defra_pinc::Result<Vec<Option<Vec<u8>>>> {
        if let Some(store) = &self.memory {
            let mut nodes = Vec::with_capacity(hashes.len());
            for hash in &hashes {
                let node = prolly::Store::get(store, hash).await?;
                nodes.push(node.map(|node| node.encode()));
            }
            return Ok(nodes);
        }
        let db = Arc::clone(&self.db);
        let pool = db.pool().cloned();
        workers::run_on(pool.as_ref(), Target::LeastLoaded, move || async move {
            db.view_tree_nodes(hashes).await
        })
        .await
        .map_err(|error| failed("reading tree nodes", error))?
        .map_err(|error| failed("reading tree nodes", error))
    }

    /// The view blocks of the definition `cids` names, in one read.
    /// The blocks `cids` names, in order, until they reach `limit` bytes.
    async fn blocks(
        &self,
        cids: Vec<Cid>,
        limit: usize,
    ) -> defra_pinc::Result<Vec<Option<Vec<u8>>>> {
        let db = Arc::clone(&self.db);
        let pool = db.pool().cloned();
        let definition = self.definition;
        workers::run_on(pool.as_ref(), Target::LeastLoaded, move || async move {
            db.view_blocks(definition, cids, limit).await
        })
        .await
        .map_err(|error| failed("reading view blocks", error))?
        .map_err(|error| failed("reading view blocks", error))
    }
}

#[async_trait]
impl NodeSource for ViewPullNodes {
    async fn node(&mut self, hash: &Hash) -> defra_pinc::Result<Option<Vec<u8>>> {
        Ok(self.nodes(vec![*hash]).await?.pop().flatten())
    }

    async fn block(&mut self, cid: &Cid) -> defra_pinc::Result<Option<Vec<u8>>> {
        Ok(self.blocks(vec![*cid], usize::MAX).await?.pop().flatten())
    }

    /// Reads the request's nodes in one read and its blocks in another, then
    /// pages them as the default does.
    async fn page(
        &mut self,
        cids: &[Cid],
        budget: usize,
    ) -> defra_pinc::Result<Vec<(Cid, Vec<u8>)>> {
        let hashes: Vec<Hash> = cids.iter().filter_map(node_hash).collect();
        let others: Vec<Cid> = cids
            .iter()
            .filter(|cid| node_hash(cid).is_none())
            .copied()
            .collect();
        let mut nodes = if hashes.is_empty() {
            Vec::new()
        } else {
            self.nodes(hashes).await?
        }
        .into_iter();
        let mut blocks = if others.is_empty() {
            Vec::new()
        } else {
            self.blocks(others, budget).await?
        }
        .into_iter();
        let mut page = Vec::new();
        let mut bytes = 0;
        for cid in cids {
            let found = if node_hash(cid).is_some() {
                nodes.next().flatten()
            } else {
                blocks.next().flatten()
            };
            let Some(found) = found else {
                break;
            };
            if !page.is_empty() && bytes + found.len() > budget {
                break;
            }
            bytes += found.len();
            page.push((*cid, found));
        }
        Ok(page)
    }
}

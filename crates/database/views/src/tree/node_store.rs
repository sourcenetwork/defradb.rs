//! The prolly-node store seen from inside one transaction: nodes read from
//! `t` with ContentAddressed reads, which are never validated, and nodes put
//! held in memory until [`TxnNodes::write`] stores those the new root
//! reaches, so an edit of many positions writes only its final paths.

use std::sync::Arc;

use datastore::NamespaceView;
use prolly::{Hash, Node};
use rapidhash::{HashMapExt, RapidHashMap};
use storage::stores::prolly_nodes::node_key;

/// The nodes of a transaction's view-level trees.
pub(crate) struct TxnNodes<'txn> {
    store: &'txn NamespaceView,
    pending: RapidHashMap<Hash, Arc<Node>>,
}

impl<'txn> TxnNodes<'txn> {
    /// The nodes behind `store`'s transaction.
    pub(crate) fn new(store: &'txn NamespaceView) -> Self {
        Self {
            store,
            pending: RapidHashMap::new(),
        }
    }

    /// Stores every node put that `root` reaches, in the transaction. A
    /// node it reaches that was not put is one the tree before the edit
    /// held, which the root the edit read keeps live, so the walk stops
    /// there. Returns how many nodes it stored.
    pub(crate) async fn write(mut self, root: Option<Hash>) -> crate::Result<usize> {
        let mut fringe: Vec<Hash> = root.into_iter().collect();
        let mut written = 0;
        while let Some(hash) = fringe.pop() {
            let Some(node) = self.pending.remove(&hash) else {
                continue;
            };
            if node.level > 0 {
                for item in &node.items {
                    fringe.push(Hash::from_slice(&item.value).map_err(crate::Error::ViewTree)?);
                }
            }
            self.store
                .root_set(&node_key(&hash), &node.encode())
                .await?;
            written += 1;
        }
        Ok(written)
    }
}

impl prolly::Store for TxnNodes<'_> {
    async fn get(&self, hash: &Hash) -> prolly::Result<Option<Arc<Node>>> {
        if let Some(node) = self.pending.get(hash) {
            return Ok(Some(Arc::clone(node)));
        }
        let bytes = self
            .store
            .root_get(&node_key(hash))
            .await
            .map_err(|error| prolly::Error::Store(error.to_string()))?;
        bytes
            .map(|bytes| Node::decode(&bytes).map(Arc::new))
            .transpose()
    }

    async fn put(&mut self, node: Node) -> prolly::Result<Hash> {
        let hash = node.hash();
        self.pending.entry(hash).or_insert_with(|| Arc::new(node));
        Ok(hash)
    }
}

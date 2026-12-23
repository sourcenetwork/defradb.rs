//! Asserts which layout a vector index's stored nodes are in: a trained
//! DiskANN index with no copy of the vector, or one that keeps it.

use std::sync::Arc;

use db::index::vector::codec::decode_node;
use db::index::vector::index::LIVE_EPOCH;
use db::DB;
use serde::{Deserialize, Serialize};
use storage::corekv::{IterOptions, Key};
use storage::keys::datastore::VectorIndexKey;
use testo::prelude::*;

use crate::scenario::Failure;
use crate::test_case::State;

/// What a trained index's stored node values hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NodeLayout {
    /// Every node is an id and a tombstone: no vector of its own, and none wide
    /// enough to hold one.
    #[default]
    CodesOnly,
    /// Every node holds the vector its index was built from.
    WithVectors,
}

/// Reads a vector index's stored node values and fails unless they are in the
/// layout asked for. Under a client that reaches the node by URL it checks
/// nothing, as the bytes are out of its reach.
///
/// The layout a trained DiskANN index takes is a node value of the id, the
/// tombstone and the counts, so `defra.index.vector.diskann_codes_only` is
/// visible at the bytes rather than only in what a search returns. A
/// collection with a lens in its history takes the other one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VectorNodeLayout {
    /// The collection the index is on.
    pub collection: String,
    /// The index's name, as `ListIndexes` reports it.
    pub index: String,
    /// The layout every node must be in.
    pub layout: NodeLayout,
}

impl Action for VectorNodeLayout {
    type TState = State;

    fn execute(&self, state: &mut State) {
        // A client that reaches the node by URL cannot read its stored bytes;
        // the steps around this one still check what it returns.
        let node = match state.node_on("db") {
            Ok(node) => node,
            Err(_) if state.url_on("db").is_ok() => return,
            Err(error) => panic!("{error}"),
        };
        let database = Arc::clone(node.database());
        let (collection, index, layout) =
            (self.collection.clone(), self.index.clone(), self.layout);
        state.block_on(async move {
            check_layout(database, &collection, &index, layout)
                .await
                .unwrap_or_else(|error| panic!("{error}"))
        });
    }
}

async fn check_layout(
    database: Arc<DB>,
    name: &str,
    index: &str,
    layout: NodeLayout,
) -> Result<(), Failure> {
    let txn = database
        .new_txn(true)
        .await
        .map_err(|error| Failure::operation(error.to_string()))?;
    let collection = txn
        .get_collection(name)
        .await
        .map_err(|error| Failure::operation(error.to_string()))?
        .ok_or_else(|| Failure::operation(format!("no collection {name}")))?;
    let collection_short_id = collection.resolved_root_id();
    let desc = collection
        .schema()
        .indexes
        .iter()
        .find(|desc| desc.name == index)
        .ok_or_else(|| Failure::operation(format!("no index {index} on {name}")))?;
    let declared = desc.vector().map_or(0, |vector| vector.dimensions as usize);

    let datastore = txn
        .datastore()
        .map_err(|error| Failure::operation(error.to_string()))?;
    let prefix = VectorIndexKey::node_prefix(collection_short_id, desc.id, LIVE_EPOCH).bytes();
    let mut iter = datastore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(|error| Failure::operation(error.to_string()))?;
    let (mut nodes, mut with_vector, mut widest) = (0usize, 0usize, 0usize);
    while let Some(pair) = iter
        .next()
        .await
        .map_err(|error| Failure::operation(error.to_string()))?
    {
        let node =
            decode_node(&pair.value).map_err(|error| Failure::operation(error.to_string()))?;
        nodes += 1;
        with_vector += usize::from(!node.vector.is_empty());
        widest = widest.max(pair.value.len());
    }
    iter.close()
        .await
        .map_err(|error| Failure::operation(error.to_string()))?;
    txn.discard().ok();
    if nodes == 0 {
        return Err(Failure::operation(format!(
            "index {index} has no nodes to check"
        )));
    }
    match layout {
        NodeLayout::CodesOnly => {
            if with_vector != 0 {
                return Err(Failure::operation(format!(
                    "{with_vector} of {nodes} nodes of index {index} still hold their vector"
                )));
            }
            // A copy of the vector alone is `dimensions * 4` bytes, so a node
            // narrower than that cannot be holding one however its counts are
            // written.
            if declared > 0 && widest >= declared * 4 {
                return Err(Failure::operation(format!(
                    "a node value of {widest} bytes is wide enough to hold the {declared}-wide vector"
                )));
            }
        }
        NodeLayout::WithVectors => {
            if with_vector != nodes {
                return Err(Failure::operation(format!(
                    "only {with_vector} of {nodes} nodes of index {index} hold their vector"
                )));
            }
        }
    }
    Ok(())
}

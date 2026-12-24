//! Runs the merge a vector index's background sweep would, when the test asks.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use testo::prelude::*;

use crate::test_case::State;

/// Merges every DiskANN index's pending writes into its graph, as the
/// background sweep does, and returns when the merge has committed.
///
/// A test that turns the sweep off (`vector_index_sweep_ms: 0`) decides when
/// the graph takes its pending writes, so a search it makes afterwards reads
/// the merged graph and not the pending log beside it. Under a client that
/// reaches the node by URL it merges nothing, as the node's database is out of
/// its reach; the steps around it still check what the node returns.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeVectorIndexes {}

impl Action for MergeVectorIndexes {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let node = match state.node_on("db") {
            Ok(node) => node,
            Err(_) if state.url_on("db").is_ok() => return,
            Err(error) => panic!("{error}"),
        };
        let database = Arc::clone(node.database());
        state.block_on(async move {
            database
                .rebuild_due_vector_indexes()
                .await
                .unwrap_or_else(|error| panic!("the vector merge failed: {error}"))
        });
    }
}

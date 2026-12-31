//! A node runs the vector sweep, so a DiskANN index's pending
//! inserts are merged into its graph without the CLI server.

use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "support/outcome.rs"]
mod outcome;

use db::index::vector::index::VectorIndex;
use defra_node::{Node, NodeBuilder};
use outcome::Result;

const TRAIN_THRESHOLD: usize = db::index::vector::engine::diskann::TRAIN_THRESHOLD as usize;

async fn pending(node: &Node) -> usize {
    let collection = node.database().get_collection("Note").unwrap().unwrap();
    let desc = collection
        .get_indexes()
        .iter()
        .find(|index| index.is_vector())
        .cloned()
        .unwrap();
    let index = VectorIndex::try_new(collection.resolved_root_id(), desc).unwrap();
    let txn = node.database().new_txn(true).await.unwrap();
    let plan = {
        let mut view = txn.datastore().unwrap();
        index.merge_plan(&mut view).await.unwrap()
    };
    let _ = txn.discard();
    plan.map_or(0, |plan| plan.pending.len())
}

/// Directions spread over the sphere, so the quantizer trained on the first
/// vectors also resolves the later ones.
fn spread(i: usize) -> String {
    let i = i as f32;
    format!(
        "[{:.6}, {:.6}, {:.6}, {:.6}]",
        i.sin(),
        (1.3 * i).cos(),
        (0.7 * i).sin(),
        (2.1 * i).cos()
    )
}

#[test]
fn a_node_merges_pending_diskann_inserts() -> Result<()> {
    workers::block_on(async { merges_pending_inserts("R: 8, m: 2").await }).unwrap()
}

#[test]
fn a_node_merges_pending_resident_code_inserts() -> Result<()> {
    workers::block_on(async { merges_pending_inserts("R: 8, m: 2, residentCodes: true").await })
        .unwrap()
}

async fn merges_pending_inserts(diskann: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let corpus = TRAIN_THRESHOLD + 76;

    let node = NodeBuilder::default().data_path(dir.path()).build().await?;
    node.add_collection(&format!(
        "type Note {{ title: String embedding: [Float32!] @index(vector: {{dimensions: 4, diskann: {{{diskann}}}}}) }}"
    ))
    .await?;
    let input = (0..corpus)
        .map(|i| format!("{{title: \"n{i}\", embedding: {}}}", spread(i)))
        .collect::<Vec<_>>()
        .join(",");
    let created = node
        .execute(&format!(
            "mutation {{ add_Note(input: [{input}]) {{ _docID }} }}"
        ))
        .await;
    assert!(created.errors.is_empty(), "{:?}", created.errors);
    let waiting = pending(&node).await;
    node.shutdown().await.unwrap();
    drop(node);
    // Training indexed the first `TRAIN_THRESHOLD`; the rest wait for a merge.
    // The sweep's first tick may already have merged them.
    assert!(waiting <= corpus - TRAIN_THRESHOLD);

    // Reopened, the sweep's first tick runs at once and merges what waits.
    let node = Arc::new(NodeBuilder::default().data_path(dir.path()).build().await?);
    let deadline = Instant::now() + Duration::from_secs(30);
    while pending(&node).await > 0 {
        assert!(
            Instant::now() < deadline,
            "the sweep never merged the pending DiskANN inserts"
        );
        workers::delay(Duration::from_millis(100))
            .unwrap()
            .await
            .unwrap();
    }

    let found = node
        .execute(
            &format!("{{ Note(limit: 1, order: {{_alias: {{sim: DESC}}}}) {{ title sim: SIMILARITY(embedding: {{vector: {}}}) }} }}", spread(corpus - 1)),
        )
        .await;
    assert!(found.errors.is_empty(), "{:?}", found.errors);
    assert_eq!(
        found
            .data
            .as_ref()
            .and_then(|data| data.pointer("/Note/0/title")),
        Some(&serde_json::json!(format!("n{}", corpus - 1))),
        "the last insert, pending until the merge, is reachable"
    );
    node.shutdown().await.unwrap();
    Ok(())
}

/// A node whose own sweep is off, holding a trained resident-codes index with
/// the inserts past the training threshold still pending, so the test runs
/// the sweep itself and nothing has searched the index yet.
async fn backlogged(dir: &std::path::Path, memory: Option<u64>) -> Node {
    let corpus = TRAIN_THRESHOLD + 76;
    let mut builder = NodeBuilder::default()
        .data_path(dir)
        .with_vector_index_sweep(Duration::ZERO);
    if let Some(bytes) = memory {
        builder = builder.with_vector_memory_budget(bytes);
    }
    let node = builder.build().await.unwrap();
    node.add_collection(
        "type Note { title: String embedding: [Float32!] @index(vector: {dimensions: 4, diskann: {R: 8, m: 2, residentCodes: true}}) }",
    )
    .await
    .unwrap();
    let input = (0..corpus)
        .map(|i| format!("{{title: \"n{i}\", embedding: {}}}", spread(i)))
        .collect::<Vec<_>>()
        .join(",");
    let created = node
        .execute(&format!(
            "mutation {{ add_Note(input: [{input}]) {{ _docID }} }}"
        ))
        .await;
    assert!(created.errors.is_empty(), "{:?}", created.errors);
    assert_eq!(pending(&node).await, corpus - TRAIN_THRESHOLD);
    node
}

async fn last_insert_is_found(node: &Node) {
    let last = TRAIN_THRESHOLD + 75;
    let found = node
        .execute(&format!(
            "{{ Note(limit: 1, order: {{_alias: {{sim: DESC}}}}) {{ title sim: SIMILARITY(embedding: {{vector: {}}}) }} }}",
            spread(last)
        ))
        .await;
    assert!(found.errors.is_empty(), "{:?}", found.errors);
    assert_eq!(
        found
            .data
            .as_ref()
            .and_then(|data| data.pointer("/Note/0/title")),
        Some(&serde_json::json!(format!("n{last}")))
    );
}

/// The sweep's merge reads the codes from the node's shared in-memory copy
/// rather than one point read each: with no search ever run on the index, the
/// codes the node keeps for it are there once the sweep has merged, charged to
/// the node's vector memory budget, and the merged index answers.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_sweep_merge_keeps_the_nodes_shared_codes() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let node = backlogged(dir.path(), None).await;
        let budget = node.database().vector_memory_budget().clone();
        assert_eq!(budget.used(), 0, "nothing has loaded the codes yet");

        node.database().rebuild_due_vector_indexes().await.unwrap();

        assert_eq!(pending(&node).await, 0, "the sweep merged the backlog");
        assert!(
            budget.used() > 0,
            "the merge left no codes in the node's shared cache"
        );
        last_insert_is_found(&node).await;
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

/// A budget too small for the codes leaves the rest to the merge's
/// transaction: the merge still lands the backlog, the answer is the same, and
/// the node never holds more than its budget.
#[test]
#[mantra_macros::req_test("defra.node.vector_memory_budget")]
fn a_sweep_merge_stays_inside_the_vector_memory_budget() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let limit = 8 * 1024;
        let node = backlogged(dir.path(), Some(limit)).await;
        let budget = node.database().vector_memory_budget().clone();
        assert_eq!(budget.limit(), limit);

        node.database().rebuild_due_vector_indexes().await.unwrap();

        assert_eq!(pending(&node).await, 0, "the sweep merged the backlog");
        // Nothing has searched the index, so what is held and what was
        // refused is the merge's load.
        assert!(budget.used() > 0, "the merge loaded no codes");
        assert!(budget.refusals() > 0, "the budget refused none of them");
        assert!(budget.used() <= limit, "{} held", budget.used());
        last_insert_is_found(&node).await;
        assert!(budget.used() <= limit, "{} held", budget.used());
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

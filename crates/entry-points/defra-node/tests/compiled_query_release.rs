//! A node closed and reopened in one process always finds its compiled-queries directory free.
//!
//! The directory is held by an advisory lock the `sagax` cache takes when the node starts and
//! releases when it closes (`defra.node.close.releases_compiled_query_cache`). Before that release
//! existed, close returned while the runtime still held the cache, so a reopen in the same
//! process could fail with `compiled queries could not start: cache directory is locked by
//! another process`. There is no sleep and no retry here: each reopen asserts on the answer.

#[path = "support/outcome.rs"]
mod outcome;

use defra_node::{Node, NodeBuilder};
use outcome::Result;
use query::sagax_bridge::{SagaxConfig, SagaxRuntime};

/// How many open, close and reopen cycles one process runs. High enough that a lock released late
/// is caught; the failure this pins was seen within the first iteration under load.
const CYCLES: usize = 200;

/// Whether the compiled-queries directory under `path` can be opened right now: proving the lock
/// is free without a sleep and without starting a node over the store.
fn directory_is_free(path: &std::path::Path) -> bool {
    SagaxRuntime::new(SagaxConfig {
        cache_dir: Some(db::compiled_queries::cache_dir_in(path)),
        ..SagaxConfig::default()
    })
    .is_ok()
}

/// A node over `path` on the production path: the builder, a disk store and compiled queries on.
async fn open(path: &std::path::Path) -> Result<Node> {
    NodeBuilder::default()
        .data_path(path)
        .build()
        .await
        .map_err(Into::into)
}

#[test]
#[mantra_macros::req_test("defra.node.close.releases_compiled_query_cache")]
fn a_reopened_node_always_finds_its_compiled_query_directory_free() -> Result<()> {
    workers::block_on(async {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("store");
        for cycle in 0..CYCLES {
            let node = open(&path).await?;
            // The collection outlives every cycle, so its definition is read back from the store;
            // this keeps the existing one once it exists.
            node.anonymous()
                .add_collection_if_missing("type User { name: String age: Int }")
                .await
                .map_err(|error| outcome::TestError::Remote(error.to_string()))?;
            // A write and a read make the node compile and answer from its cache, which is what
            // holds the directory lock.
            let added = node
                .execute(&format!(
                    r#"mutation {{ add_User(input: {{name: "u-{cycle}", age: {cycle}}}) {{ _docID }} }}"#
                ))
                .await;
            assert!(
                added.errors.is_empty(),
                "cycle {cycle} could not write: {:?}",
                added.errors
            );
            // The reopened store holds every write so far: a cache read back from disk still
            // answers the records, not just an empty collection.
            let read = node.execute("query { User { name } }").await;
            assert!(
                read.errors.is_empty(),
                "cycle {cycle} could not read: {:?}",
                read.errors
            );
            let stored = read
                .data
                .as_ref()
                .and_then(|data| data.get("User"))
                .and_then(|users| users.as_array())
                .map(Vec::len)
                .unwrap_or_default();
            assert_eq!(
                stored,
                cycle + 1,
                "cycle {cycle}: the reopened store read back {stored} documents"
            );
            node.shutdown().await.unwrap();
            // The requirement is about shutdown's return, not about the node being dropped: the
            // directory must be free now, while the node that held it is still alive.
            assert!(
                directory_is_free(&path),
                "cycle {cycle}: the compiled-queries directory was still locked when shutdown returned"
            );
            drop(node);
            assert!(
                directory_is_free(&path),
                "cycle {cycle}: the compiled-queries directory was locked after the node dropped"
            );
        }
        Ok(())
    })
    .unwrap()
}

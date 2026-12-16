//! Compiled queries are a node option: on by default, off on request, kept in
//! the store's directory, and bounded by a limit that must be at least 16 MiB.

use defra_node::{Node, StoreProfile};

const MIN_CACHE_BYTES: u64 = 16 * 1024 * 1024;

#[test]
fn compiled_queries_are_on_unless_the_node_turns_them_off() {
    workers::block_on(async {
        let on = Node::builder().build().await.unwrap();
        assert!(on.compiled_query_stats().is_some());
        on.shutdown().await.unwrap();

        let off = Node::builder()
            .with_compiled_queries(false)
            .build()
            .await
            .unwrap();
        assert!(off.compiled_query_stats().is_none());
        off.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_node_on_disk_keeps_compiled_queries_in_its_store_directory() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let node = Node::builder().data_path(dir.path()).build().await.unwrap();
        assert!(dir.path().join("compiled-queries").is_dir());
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_limit_under_the_minimum_fails_a_node_on_disk_and_not_one_in_memory() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let refused = Node::builder()
            .data_path(dir.path())
            .with_compiled_query_cache_bytes(MIN_CACHE_BYTES - 1)
            .build()
            .await
            .err()
            .expect("a limit under the minimum is refused");
        assert_eq!(
            refused.to_string(),
            "compiled query cache size must be at least 16777216 bytes; turn compiled queries off instead"
        );

        let in_memory = Node::builder()
            .with_compiled_query_cache_bytes(MIN_CACHE_BYTES - 1)
            .build()
            .await
            .unwrap();
        assert!(in_memory.compiled_query_stats().is_some());
        in_memory.shutdown().await.unwrap();

        let off = Node::builder()
            .data_path(dir.path())
            .with_compiled_queries(false)
            .with_compiled_query_cache_bytes(MIN_CACHE_BYTES - 1)
            .build()
            .await
            .unwrap();
        assert!(off.compiled_query_stats().is_none());
        off.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn an_embedded_node_starts_with_the_smallest_limits() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let node = Node::builder()
            .data_path(dir.path())
            .with_store_profile(StoreProfile::Embedded)
            .build()
            .await
            .unwrap();
        assert!(node.compiled_query_stats().is_some());
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_node_starts_and_stops_with_sharing_on_or_off() {
    workers::block_on(async {
        for sharing in [true, false] {
            let node = Node::builder()
                .with_compiled_query_sharing(sharing)
                .build()
                .await
                .unwrap();
            let stats = node
                .compiled_query_stats()
                .expect("compiled queries are on");
            assert_eq!((stats.shared, stats.received, stats.refused), (0, 0, 0));
            node.shutdown().await.unwrap();
        }
    })
    .unwrap();
}

#[test]
fn a_refused_limit_leaves_the_store_free_for_the_next_build() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let refused = Node::builder()
            .data_path(dir.path())
            .with_compiled_query_cache_bytes(1)
            .build()
            .await
            .err()
            .expect("a limit of one byte is refused");
        assert!(refused.to_string().contains("at least 16777216 bytes"));

        let node = Node::builder()
            .data_path(dir.path())
            .with_compiled_query_cache_bytes(MIN_CACHE_BYTES)
            .build()
            .await
            .unwrap();
        node.add_collection("type Note { title: String }")
            .await
            .unwrap();
        let response = node
            .execute(r#"mutation { add_Note(input: {title: "a"}) { _docID } }"#)
            .await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        let response = node.execute("{ Note { title } }").await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert!(response.data.expect("data").to_string().contains("\"a\""));
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_node_on_disk_releases_its_directory_on_shutdown() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let node = Node::builder().data_path(dir.path()).build().await.unwrap();
        node.add_collection("type Note { title: String }")
            .await
            .unwrap();
        let response = node.execute("{ Note { title } }").await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        node.shutdown().await.unwrap();
        drop(node);

        let again = Node::builder().data_path(dir.path()).build().await.unwrap();
        again.shutdown().await.unwrap();
    })
    .unwrap();
}

/// Query shapes that leave compiled-query jobs queued when they return, so the node's job
/// round may still be running on a blocking thread when it shuts down.
const SHAPES: [&str; 4] = [
    "{ Note(filter: {n: {_gt: 3}}) { title n } }",
    "{ Note(filter: {n: {_lt: 40}, title: {_ne: \"x\"}}) { n } }",
    "{ Note(order: {n: DESC}, limit: 5) { title } }",
    "{ Note(filter: {_or: [{n: {_eq: 7}}, {n: {_ge: 50}}]}) { title n } }",
];

/// Every shutdown lets go of the compiled-query cache, so opening the node again at once never
/// finds its directory locked, even when a job round is still in flight at shutdown (#4109).
/// Whether a round is in flight depends on timing, so without the fix this fails under load only.
#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
fn a_node_closed_and_reopened_two_hundred_times_never_finds_its_cache_locked() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        for turn in 0..200 {
            let node = Node::builder()
                .data_path(dir.path())
                .build()
                .await
                .unwrap_or_else(|error| panic!("open {turn}: {error}"));
            if turn == 0 {
                node.add_collection("type Note { title: String n: Int }")
                    .await
                    .unwrap();
                for n in 0..64 {
                    let response = node
                        .execute(&format!(
                            r#"mutation {{ add_Note(input: {{title: "t{n}", n: {n}}}) {{ _docID }} }}"#
                        ))
                        .await;
                    assert!(!response.has_errors(), "{:?}", response.errors);
                }
            }
            for shape in SHAPES {
                let response = node.execute(shape).await;
                assert!(!response.has_errors(), "{shape}: {:?}", response.errors);
            }
            node.shutdown().await.unwrap();
            drop(node);
        }
    })
    .unwrap();
}

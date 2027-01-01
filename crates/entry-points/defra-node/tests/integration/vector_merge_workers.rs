use defra_node::{Node, VectorMergeWorkers};

/// The count a node is built with is the one its database merges on; a node
/// built without one gets `auto`.
#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn the_builder_sets_the_vector_merge_workers() {
    workers::block_on(async {
        let three = VectorMergeWorkers::Count(3.try_into().unwrap());
        let node = Node::builder()
            .with_vector_merge_workers(three)
            .build()
            .await
            .unwrap();
        assert_eq!(node.database().vector_merge_workers(), three);
        node.shutdown().await.unwrap();

        let node = Node::builder().build().await.unwrap();
        assert_eq!(
            node.database().vector_merge_workers(),
            VectorMergeWorkers::Auto
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

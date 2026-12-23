use db::index::vector::engine::hnsw::Hnsw;
use db::index::vector::params::Params;
use db::index::vector::store::{MemoryNodeStore, Meta, Node, NodeId, VectorNodeStore};
use defra_core::vector::Metric;

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.hnsw_small_index")]
fn bounded_search_scores_disconnected_records_in_a_legacy_graph() {
    workers::block_on(async {
        let mut store = MemoryNodeStore::default();
        let entry = NodeId(1);
        let matching = NodeId(2);
        let tied = NodeId(3);
        let deleted = NodeId(4);
        let query = [1.0f32, 0.0];
        store
            .put_node(Node::new(entry, vec![0.0, 1.0], 0))
            .await
            .unwrap();
        for id in [matching, tied, deleted] {
            let mut node = Node::new(id, query.to_vec(), 0);
            node.deleted = id == deleted;
            store.put_node(node).await.unwrap();
        }
        store
            .put_meta(Meta {
                entry_point: entry,
                top_layer: 0,
                live: 0,
                waste: 0,
                rebuilds: 0,
            })
            .await
            .unwrap();
        let index = Hnsw::new(store, Metric::Cosine, Params::default(), 0);

        let results = index.search_with_ef(&query, 1, 4).await.unwrap();
        assert_eq!(results[0].id, matching);
        assert_eq!(results[0].distance, 0.0);

        let results = index
            .search_with_ef_where(&query, 2, 4, &|id| id != matching)
            .await
            .unwrap();
        assert_eq!(
            results.iter().map(|hit| hit.id).collect::<Vec<_>>(),
            [tied, entry]
        );

        let results = index.search_with_ef(&query, 1, 3).await.unwrap();
        assert_eq!(results[0].id, entry);
    })
    .unwrap();
}

#[test]
fn repeated_vectors_keep_the_graph_route_to_a_distinct_match() {
    workers::block_on(async {
        let mut index = Hnsw::new(
            MemoryNodeStore::new(),
            Metric::Cosine,
            Params::default(),
            (2 << 32) | 2,
        );
        for id in 1..=41 {
            index.insert(NodeId(id), &[0.0f32, 1.0]).await.unwrap();
        }
        let matching = NodeId(42);
        let query = [1.0f32, 0.0];
        index.insert(matching, &query).await.unwrap();

        let results = index.search_with_ef(&query, 1, 32).await.unwrap();
        assert_eq!(results[0].id, matching);
        assert_eq!(results[0].distance, 0.0);
    })
    .unwrap();
}

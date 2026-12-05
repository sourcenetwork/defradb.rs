//! An index created with `dimensions: 0` takes its width from the first
//! vector inserted; nothing in the schema can resolve it.

use db::index::vector::engine::ann::VectorIndexEngine;

const SEED: u64 = 0x0D1E_2F30;

#[test]
fn a_second_vector_of_a_different_width_is_refused() {
    workers::block_on(async {
        let mut graph = crate::support::graph(SEED);
        graph
            .insert(
                db::index::vector::store::NodeId(1),
                &[1.0f32, 0.0, 0.0, 0.0],
            )
            .await
            .expect("the first vector fixes the width");

        let err = graph
            .insert(db::index::vector::store::NodeId(2), &[0.0f32, 1.0, 0.0])
            .await
            .expect_err("a narrower vector must be refused");

        assert_eq!(
            err.to_string(),
            "invalid document: vector index holds 4-dimension vectors, got 3"
        );
        let db::Error::VectorDimensionMismatch(cause) = err else {
            panic!("the database error must retain the dimensions");
        };
        assert_eq!((cause.indexed, cause.got), (4, 3));
    })
    .unwrap()
}

#[test]
fn a_wider_vector_is_refused_too() {
    workers::block_on(async {
        let mut graph = crate::support::graph(SEED);
        graph
            .insert(db::index::vector::store::NodeId(1), &[1.0f32, 0.0])
            .await
            .unwrap();
        assert!(graph
            .insert(db::index::vector::store::NodeId(2), &[0.0f32, 1.0, 0.5])
            .await
            .is_err());
    })
    .unwrap()
}

#[test]
fn the_width_holds_across_many_inserts() {
    workers::block_on(async {
        let mut graph = crate::support::graph(SEED);
        let mut corpus = crate::support::Corpus::new(SEED);
        for (id, vector) in corpus.vectors(64, 8).into_iter().enumerate() {
            graph
                .insert(db::index::vector::store::NodeId(id as u64 + 1), &vector)
                .await
                .expect("every vector is 8 wide");
        }

        assert!(graph
            .insert(db::index::vector::store::NodeId(65), &[0.5f32; 7])
            .await
            .is_err());
        assert!(graph
            .insert(db::index::vector::store::NodeId(66), &[0.5f32; 9])
            .await
            .is_err());
    })
    .unwrap()
}

#[test]
fn a_query_of_the_wrong_width_is_refused() {
    workers::block_on(async {
        let mut graph = crate::support::graph(SEED);
        let mut corpus = crate::support::Corpus::new(SEED);
        for (id, vector) in corpus.vectors(16, 4).into_iter().enumerate() {
            graph
                .insert(db::index::vector::store::NodeId(id as u64 + 1), &vector)
                .await
                .unwrap();
        }

        assert!(
            graph.search(&[1.0f32, 0.0], 5, None).await.is_err(),
            "a short query must not be answered from its shared prefix"
        );
        assert!(graph
            .search(&[1.0f32, 0.0, 0.0, 0.0], 5, None)
            .await
            .is_ok());
    })
    .unwrap()
}

#[test]
fn an_empty_graph_answers_any_width_with_nothing() {
    workers::block_on(async {
        let graph = crate::support::graph(SEED);
        assert!(graph
            .search(&[1.0f32, 0.0, 0.0], 5, None)
            .await
            .unwrap()
            .is_empty());
    })
    .unwrap()
}

#[test]
fn the_check_applies_to_every_element_width() {
    workers::block_on(async {
        let mut graph = crate::support::graph(SEED);
        graph
            .insert(
                db::index::vector::store::NodeId(1),
                &[3.0f64, 4.0, 0.0, 0.0],
            )
            .await
            .unwrap();

        assert!(graph.search(&[3i32, 4, 0], 1, None).await.is_err());
        assert!(graph.search(&[3i64, 4, 0, 0], 1, None).await.is_ok());
        assert!(graph
            .insert(db::index::vector::store::NodeId(2), &[1i32, 2])
            .await
            .is_err());
    })
    .unwrap()
}

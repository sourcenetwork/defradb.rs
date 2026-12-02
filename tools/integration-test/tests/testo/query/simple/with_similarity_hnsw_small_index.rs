//! A small HNSW index finds the nearest vector even when its graph cannot
//! reach it (`defra.query.simple.similarity.hnsw_small_index`).

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::action::ActionInstance;

const DUPLICATES: usize = 41;

/// 41 documents share one vector and `near`, the only other vector, is
/// added after `before` of them.
fn near_after(before: usize) -> Vec<ActionInstance<Actions>> {
    let mut actions: Vec<ActionInstance<Actions>> = vec![AddCollection {
        sdl: "type User { name: String n: Int vector: [Float32!] @index(vector: {dimensions: 3, hnsw: {metric: COSINE}}) }".into(),
        ..Default::default()
    }
    .into()];
    let user = |name: &str, n: usize, vector: [f32; 3]| -> ActionInstance<Actions> {
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": name, "n": n, "vector": vector })),
            ..Default::default()
        }
        .into()
    };
    for n in 0..DUPLICATES {
        if n == before {
            actions.push(user("near", n, [1.0, 0.0, 0.0]));
        }
        actions.push(user("dup", n, [0.0, 1.0, 0.0]));
    }
    if before == DUPLICATES {
        actions.push(user("near", DUPLICATES, [1.0, 0.0, 0.0]));
    }
    actions.push(
        Request {
            request: "query { User(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0, 0]}) } }".into(),
            expected_data: json!({ "User": [{ "name": "near", "sim": 1.0 }] }),
            ..Default::default()
        }
        .into(),
    );
    actions
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.hnsw_small_index")]
fn a_small_hnsw_index_finds_a_vector_added_second_among_duplicates() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: near_after(1),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.hnsw_small_index")]
fn a_small_hnsw_index_finds_a_vector_added_among_duplicates() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: near_after(20),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.hnsw_small_index")]
fn a_small_hnsw_index_finds_a_vector_added_after_duplicates() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: near_after(DUPLICATES),
        ..Default::default()
    }
    .execute();
}

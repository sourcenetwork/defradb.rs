use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::action::ActionInstance;

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.hnsw_repeated_vectors")]
fn hnsw_finds_a_distinct_match_beyond_the_search_breadth() {
    let mut actions: Vec<ActionInstance<Actions>> = vec![AddCollection {
        sdl: "type User { name: String n: Int vector: [Float32!] @index(vector: {dimensions: 3, hnsw: {metric: COSINE}}) }".into(),
        ..Default::default()
    }
    .into()];
    for n in 0..=100 {
        let (name, vector) = if n == 100 {
            ("near", [1, 0, 0])
        } else {
            ("dup", [0, 1, 0])
        };
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": name, "n": n, "vector": vector })),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: "query { User(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0, 0]}) } }".into(),
            expected_data: json!({ "User": [{ "name": "near", "sim": 1.0 }] }),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

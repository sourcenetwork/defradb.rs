//! A scan decodes only the fields its query uses, and nothing a user can see
//! changes for it (`defra.query.unselected_fields`): rows, order and scores are
//! the ones a query that selects every field gets, and `fieldFetches` still
//! counts every stored field of each document the scan read.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const SDL: &str = r#"type Memory {
    memory: String @fulltext
    user_id: String @index
    embedding: [Float32!]
}"#;

fn collection() -> TestCase {
    TestCase {
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: SDL.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Memory".into(),
                docs: Some(vec![
                    json!({"memory": "alpha", "user_id": "u0", "embedding": [0.1, 0.2, 0.3]}),
                    json!({"memory": "alpha alpha beta", "user_id": "u0", "embedding": [0.4, 0.5, 0.6]}),
                    json!({"memory": "alpha beta gamma delta", "user_id": "u0", "embedding": [0.7, 0.8, 0.9]}),
                    json!({"memory": "alpha beta", "user_id": "u1", "embedding": [1, 1, 1]}),
                ]),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
}

fn request(case: &mut TestCase, request: &str, expected: Value) {
    case.actions.push(
        Request {
            request: request.into(),
            expected_data: expected,
            ..Default::default()
        }
        .into(),
    );
}

/// A filtered search ranks the same rows with the same scores whether or not
/// the query selects the embedding the search never reads.
#[test]
#[mantra_macros::req_test("defra.query.unselected_fields")]
fn a_filtered_search_scores_the_same_with_the_vector_selected() {
    let mut case = collection();
    case.id = integration_test::scenario_id!();
    let rows = |embeddings: Option<[Value; 3]>| {
        let mut rows = vec![
            json!({"memory": "alpha", "kw": m::same("alpha")}),
            json!({"memory": "alpha alpha beta", "kw": m::same("alpha alpha beta")}),
            json!({"memory": "alpha beta gamma delta", "kw": m::same("alpha beta gamma delta")}),
        ];
        for (row, embedding) in rows.iter_mut().zip(embeddings.into_iter().flatten()) {
            row["embedding"] = embedding;
        }
        json!({"Memory": rows})
    };
    request(
        &mut case,
        r#"{ Memory(filter: {user_id: {_eq: "u0"}}, order: {memory: ASC}) {
            memory kw: BM25(query: "alpha", fields: ["memory"])
        } }"#,
        rows(None),
    );
    request(
        &mut case,
        r#"{ Memory(filter: {user_id: {_eq: "u0"}}, order: {memory: ASC}) {
            memory embedding kw: BM25(query: "alpha", fields: ["memory"])
        } }"#,
        rows(Some([
            json!([0.1, 0.2, 0.3]),
            json!([0.4, 0.5, 0.6]),
            json!([0.7, 0.8, 0.9]),
        ])),
    );
    case.execute();
}

/// A selected vector renders as the shortest decimal of each element, as it
/// does when the scan reads every field.
#[test]
#[mantra_macros::req_test("defra.query.unselected_fields")]
fn a_selected_vector_renders_its_decimal_values() {
    let mut case = collection();
    case.id = integration_test::scenario_id!();
    request(
        &mut case,
        r#"{ Memory(filter: {user_id: {_eq: "u1"}}) { embedding } }"#,
        json!({"Memory": [{"embedding": [1, 1, 1]}]}),
    );
    request(
        &mut case,
        r#"{ Memory(filter: {user_id: {_eq: "u0"}}, order: {memory: ASC}, limit: 1) { embedding } }"#,
        json!({"Memory": [{"embedding": [0.1, 0.2, 0.3]}]}),
    );
    case.execute();
}

/// A query that selects one of a document's three fields reads three:
/// `fieldFetches` counts what the scan fetched, not what it decoded.
#[test]
#[mantra_macros::req_test("defra.explain.execute.stored_field_fetches")]
fn explain_counts_every_stored_field_of_a_partly_selected_document() {
    let mut case = collection();
    case.id = integration_test::scenario_id!();
    for (selection, filter) in [
        ("user_id", r#"{user_id: {_eq: "u0"}}"#),
        ("memory", r#"{user_id: {_eq: "u0"}}"#),
        ("memory", r#"{memory: {_ne: "nothing"}}"#),
    ] {
        let docs = if filter.contains("u0") { 3 } else { 4 };
        request(
            &mut case,
            &format!(
                "query @explain(type: execute) {{ Memory(filter: {filter}) {{ {selection} }} }}"
            ),
            m::explain_scan(json!({"docFetches": docs, "fieldFetches": docs * 3})),
        );
    }
    case.execute();
}

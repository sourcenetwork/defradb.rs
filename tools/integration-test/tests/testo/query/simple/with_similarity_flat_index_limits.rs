//! Flat COSINE indexes rank normalized `f32` vectors and omit vectors without a
//! usable direction. Their routed page can differ from exhaustive `f64`
//! scoring in exactly those two cases.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

// Go has no flat vector index.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn fixture(docs: Vec<Value>) -> TestCase {
    typed_fixture("Float32", docs)
}

fn typed_fixture(element: &str, docs: Vec<Value>) -> TestCase {
    TestCase {
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: r#"type User {
                    name: String
                    embedding: [Float32!] @index(vector: {dimensions: 2, flat: {metric: COSINE}})
                }"#
                .replace("Float32", element)
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                docs: Some(docs),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.flat_index_limits")]
fn a_flat_cosine_page_scales_before_narrowing() {
    let x = 7.07106782e-16;
    let mut case = typed_fixture(
        "Float64",
        vec![
            json!({"name": "off_axis", "embedding": [1, 2]}),
            json!({"name": "diagonal", "embedding": [x, x]}),
        ],
    );
    case.id = integration_test::scenario_id!();
    case.actions.push(
        Request {
            request: routed_query(1).into(),
            expected_data: json!({"User": [{
                "name": "diagonal",
                "sim": m::similarity_score("COSINE", json!([x, x]), json!([1, 0]))
            }]}),
            expected_extensions: m::any_of(json!([null, {}])),
            ..Default::default()
        }
        .into(),
    );
    case.execute();
}

fn filter_warning() -> Value {
    json!({"warnings": [{
        "code": "VECTOR_INDEX_UNUSED",
        "detail": {"field": "embedding", "reason": "filter"},
        "message": "similarity query on field 'embedding' did not use the vector index"
    }]})
}

fn routed_query(limit: usize) -> String {
    format!(
        "query {{ User(order: {{_alias: {{sim: DESC}}}}, limit: {limit}) {{ name sim: SIMILARITY(embedding: {{vector: [1, 0]}}) }} }}"
    )
}

fn exhaustive_query(limit: usize) -> String {
    format!(
        "query {{ User(filter: {{name: {{_ne: \"missing\"}}}}, order: {{_alias: {{sim: DESC}}}}, limit: {limit}) {{ name sim: SIMILARITY(embedding: {{vector: [1, 0]}}) }} }}"
    )
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.flat_index_limits")]
fn a_flat_cosine_page_omits_a_directionless_vector_but_exhaustive_scoring_keeps_it() {
    let mut case = fixture(vec![
        json!({"name": "zero", "embedding": [0, 0]}),
        json!({"name": "opposed", "embedding": [-1, 0]}),
    ]);
    case.id = integration_test::scenario_id!();
    case.actions.extend([
        Request {
            request: routed_query(1).into(),
            expected_data: json!({"User": [{
                "name": "opposed",
                "sim": m::similarity_score("COSINE", json!([-1, 0]), json!([1, 0]))
            }]}),
            expected_extensions: m::any_of(json!([null, {}])),
            ..Default::default()
        }
        .into(),
        Request {
            request: exhaustive_query(1).into(),
            expected_data: json!({"User": [{
                "name": "zero",
                "sim": m::similarity_score("COSINE", json!([0, 0]), json!([1, 0]))
            }]}),
            expected_extensions: filter_warning(),
            ..Default::default()
        }
        .into(),
    ]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.flat_index_limits")]
fn a_flat_cosine_short_page_falls_back_to_an_omitted_vector() {
    let mut case = fixture(vec![
        json!({"name": "zero", "embedding": [0, 0]}),
        json!({"name": "opposed", "embedding": [-1, 0]}),
    ]);
    case.id = integration_test::scenario_id!();
    case.actions.push(
        Request {
            request: routed_query(2).into(),
            expected_data: json!({"User": [
                {
                    "name": "zero",
                    "sim": m::similarity_score("COSINE", json!([0, 0]), json!([1, 0]))
                },
                {
                    "name": "opposed",
                    "sim": m::similarity_score("COSINE", json!([-1, 0]), json!([1, 0]))
                }
            ]}),
            expected_extensions: m::any_of(json!([null, {}])),
            ..Default::default()
        }
        .into(),
    );
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.flat_index_limits")]
fn a_flat_cosine_tie_uses_the_short_id_break_where_exhaustive_scoring_orders_exactly() {
    // `rounded` is inserted first, so it gets the lower short ID and wins the tie.
    let mut case = fixture(vec![
        json!({"name": "rounded", "embedding": [1, 0.0001]}),
        json!({"name": "exact", "embedding": [1, 0]}),
    ]);
    case.id = integration_test::scenario_id!();
    case.actions.extend([
        Request {
            request: routed_query(1).into(),
            expected_data: json!({"User": [{
                "name": "rounded",
                "sim": m::similarity_score("COSINE", json!([1, 0.0001]), json!([1, 0]))
            }]}),
            expected_extensions: m::any_of(json!([null, {}])),
            ..Default::default()
        }
        .into(),
        Request {
            request: routed_query(2).into(),
            expected_data: json!({"User": [
                {"name": "exact", "sim": m::similarity_score("COSINE", json!([1, 0]), json!([1, 0]))},
                {"name": "rounded", "sim": m::similarity_score("COSINE", json!([1, 0.0001]), json!([1, 0]))}
            ]}),
            expected_extensions: m::any_of(json!([null, {}])),
            ..Default::default()
        }
        .into(),
        Request {
            request: exhaustive_query(1).into(),
            expected_data: json!({"User": [{
                "name": "exact",
                "sim": m::similarity_score("COSINE", json!([1, 0]), json!([1, 0]))
            }]}),
            expected_extensions: filter_warning(),
            ..Default::default()
        }
        .into(),
    ]);
    case.execute();
}

//! `SIMILARITY` scores each element of a `[Float32!]` field as the 32-bit value
//! the field stores (`defra.query.simple.similarity.stored_values`), so a score
//! is the same whether the query also selects the vector, filters on it or
//! reads it from a scan that never decodes the other fields.
//!
//! Every embedding here is a decimal no 32-bit float holds exactly (`0.1`
//! stores as `0.10000000149011612`), and the `DOT` metric of a one-element
//! overlap makes the score that stored value itself, so a score read from the
//! shortest decimal (`0.1`) differs from it in the eighth digit.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// What `0.1`, `0.3` and `0.7` read as once stored in 32 bits.
const TENTH: f64 = 0.100_000_001_490_116_12;
const THREE_TENTHS: f64 = 0.300_000_011_920_928_96;
const SEVEN_TENTHS: f64 = 0.699_999_988_079_071;

fn fixture() -> TestCase {
    TestCase {
        client_types: Some(CLIENTS),
        actions: vec![
            AddCollection {
                sdl: r#"type Memory {
                    memory: String
                    user_id: String @index
                    embedding: [Float32!] @index(vector: {dimensions: 3, flat: {metric: DOT}})
                }"#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Memory".into(),
                docs: Some(vec![
                    json!({"memory": "tenth", "user_id": "u0", "embedding": [0.1, 0, 0]}),
                    json!({"memory": "three tenths", "user_id": "u0", "embedding": [0.3, 0.2, 0]}),
                    json!({"memory": "seven tenths", "user_id": "u1", "embedding": [0.7, 0, 0]}),
                ]),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
}

/// A filtered similarity query skips the vector index and says so.
fn filter_warning() -> Value {
    json!({"warnings": [{
        "code": "VECTOR_INDEX_UNUSED",
        "detail": {"field": "embedding", "reason": "filter"},
        "message": "similarity query on field 'embedding' did not use the vector index"
    }]})
}

fn run(scenario: &'static str, query: &str, expected_data: Value, expected_extensions: Value) {
    let mut case = fixture();
    case.id = scenario;
    case.actions.push(
        Request {
            request: query.into(),
            expected_data,
            expected_extensions,
            ..Default::default()
        }
        .into(),
    );
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.stored_values")]
fn a_filtered_score_is_the_stored_value() {
    run(
        integration_test::scenario_id!(),
        r#"{ Memory(filter: {user_id: {_eq: "u0"}}, order: {_alias: {sim: DESC}}) {
            memory sim: SIMILARITY(embedding: {vector: [1, 0, 0]})
        } }"#,
        json!({"Memory": [
            {"memory": "three tenths", "sim": THREE_TENTHS},
            {"memory": "tenth", "sim": TENTH},
        ]}),
        filter_warning(),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.stored_values")]
fn selecting_the_vector_does_not_change_the_score() {
    run(
        integration_test::scenario_id!(),
        r#"{ Memory(filter: {user_id: {_eq: "u0"}}, order: {_alias: {sim: DESC}}) {
            memory embedding sim: SIMILARITY(embedding: {vector: [1, 0, 0]})
        } }"#,
        json!({"Memory": [
            {"memory": "three tenths", "embedding": [0.3, 0.2, 0], "sim": THREE_TENTHS},
            {"memory": "tenth", "embedding": [0.1, 0, 0], "sim": TENTH},
        ]}),
        filter_warning(),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.stored_values")]
fn a_search_the_index_answers_scores_the_stored_value() {
    run(
        integration_test::scenario_id!(),
        r#"{ Memory(order: {_alias: {sim: DESC}}, limit: 3) {
            memory sim: SIMILARITY(embedding: {vector: [1, 0, 0]})
        } }"#,
        json!({"Memory": [
            {"memory": "seven tenths", "sim": SEVEN_TENTHS},
            {"memory": "three tenths", "sim": THREE_TENTHS},
            {"memory": "tenth", "sim": TENTH},
        ]}),
        m::any_of(json!([null, {}])),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.stored_values")]
fn a_filter_on_the_vector_matches_its_decimal_values() {
    run(
        integration_test::scenario_id!(),
        r#"{ Memory(filter: {user_id: {_eq: "u0"}, embedding: {_any: {_eq: 0.3}}}) {
            memory sim: SIMILARITY(embedding: {vector: [1, 0, 0]})
        } }"#,
        json!({"Memory": [{"memory": "three tenths", "sim": THREE_TENTHS}]}),
        filter_warning(),
    );
}

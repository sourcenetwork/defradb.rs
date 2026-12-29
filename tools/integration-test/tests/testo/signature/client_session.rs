//! The HTTP client-signing session asks for each wave of a create once and
//! refuses an answer that re-signs a wave or signs outside the approved graph
//! (`defra.signature.client_session`).

use integration_test::actions::{
    Actions, AddCollection, ClientSigningSession, Request, SigningMisstep,
};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const CREATE: &str = r#"mutation { add_Users(input: {name: "John"}) { name } }"#;

fn session(
    id: &'static str,
    misstep: Option<SigningMisstep>,
    expected: Result<serde_json::Value, &str>,
) {
    let (expected_data, expected_error) = match expected {
        Ok(data) => (data, None),
        Err(error) => (serde_json::Value::Null, Some(error.to_owned())),
    };
    let users = if expected_error.is_some() {
        json!({ "Users": [] })
    } else {
        json!({ "Users": [{ "name": "John" }] })
    };
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Users { name: String }".into(),
            ..Default::default()
        }
        .into(),
        ClientSigningSession {
            request: CREATE.into(),
            misstep,
            expected_data,
            expected_error,
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: users,
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::RustHttp]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.waves")]
fn a_client_that_signs_each_wave_once_creates_the_document() {
    session(
        integration_test::scenario_id!(),
        None,
        Ok(json!({ "add_Users": [{ "name": "John" }] })),
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.resigned")]
fn a_client_that_answers_a_wave_twice_is_refused() {
    session(
        integration_test::scenario_id!(),
        Some(SigningMisstep::AnswerTwice),
        Err("signing wave 1 was already signed"),
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.keepalive")]
fn a_client_that_pings_before_answering_a_wave_still_creates_the_document() {
    session(
        integration_test::scenario_id!(),
        Some(SigningMisstep::PingBeforeAnswer),
        Ok(json!({ "add_Users": [{ "name": "John" }] })),
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.keepalive")]
fn a_client_that_pings_before_its_start_still_creates_the_document() {
    session(
        integration_test::scenario_id!(),
        Some(SigningMisstep::PingBeforeStart),
        Ok(json!({ "add_Users": [{ "name": "John" }] })),
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.reuse")]
fn a_client_that_starts_another_operation_between_waves_loses_the_socket() {
    session(
        integration_test::scenario_id!(),
        Some(SigningMisstep::SecondStartBetweenWaves),
        Err("the server closed the signing session"),
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.outside_graph")]
fn a_client_that_answers_an_unrequested_wave_is_refused() {
    session(
        integration_test::scenario_id!(),
        Some(SigningMisstep::UnrequestedWave),
        Err("signing wave 9 is outside the approved graph"),
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.outside_graph")]
fn a_client_that_signs_a_block_outside_the_graph_is_refused() {
    session(
        integration_test::scenario_id!(),
        Some(SigningMisstep::ForeignBlock),
        Err("signature 0 of signing wave 1 does not sign a block of the approved graph"),
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.key_spelling")]
fn a_key_in_capital_letters_is_refused_and_writes_nothing() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            ClientSigningSession {
                request: CREATE.into(),
                misstep: Some(SigningMisstep::KeyInCapitals),
                expected_error: Some(
                    "the public key is not valid: client signing takes an Ed25519 public key in hex"
                        .into(),
                ),
                check_closed_after_refusal: true,
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({"Users": []}),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp]),
        ..Default::default()
    }
    .execute();
}

fn approved_batches(id: &'static str, batches: Vec<Vec<serde_json::Value>>) {
    let expected = batches
        .iter()
        .map(|inputs| {
            let waves = if inputs.len() > 1024 { 4 } else { 2 };
            json!({"documents": inputs.len(), "waves": waves})
        })
        .collect::<Vec<_>>();
    TestCase {
        id,
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String age: Int }".into(),
                ..Default::default()
            }
            .into(),
            ClientSigningSession {
                approved_batches: batches,
                expected_data: json!({"batches": expected}),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test(
    "defra.document.id.client_signed_batch",
    "defra.signature.client_session.batch"
)]
fn array_create_returns_precomputed_ids_in_input_order() {
    approved_batches(
        integration_test::scenario_id!(),
        vec![vec![
            json!({"name": "shared", "age": 2}),
            json!({"name": "shared", "age": 1}),
        ]],
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.batch")]
fn array_create_accepts_chunked_waves() {
    approved_batches(
        integration_test::scenario_id!(),
        vec![(0..1025)
            .map(|age| json!({"name": "shared", "age": age}))
            .collect()],
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.reuse")]
fn the_same_socket_accepts_sequential_creates() {
    approved_batches(
        integration_test::scenario_id!(),
        vec![
            vec![json!({"name": "shared", "age": 1})],
            vec![json!({"name": "shared", "age": 2})],
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.reuse")]
fn a_refused_socket_cannot_start_another_create() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            ClientSigningSession {
                request: CREATE.into(),
                misstep: Some(SigningMisstep::ForeignBlock),
                expected_error: Some(
                    "signature 0 of signing wave 1 does not sign a block of the approved graph"
                        .into(),
                ),
                check_closed_after_refusal: true,
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({"Users": []}),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.document.id.client_signed_batch")]
fn array_create_refuses_reordered_returned_ids() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            ClientSigningSession {
                approved_batches: vec![vec![json!({"name": "first"}), json!({"name": "second"})]],
                reverse_batch_response: true,
                expected_error: Some("server returned a different document ID".into()),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp]),
        ..Default::default()
    }
    .execute();
}

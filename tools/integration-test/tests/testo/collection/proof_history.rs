use integration_test::actions::{AddCollection, Request};
use integration_test::{m, test_case::TestCase};
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.retention.checkpoint")]
fn a_proof_history_collection_writes_blake2s_commits() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Entry @proofHistory { title: String }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_Entry(input: {title: "draft"}) { title } }"#.into(),
            expected_data: json!({"add_Entry": [{"title": "draft"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ Entry { title } }".into(),
            expected_data: json!({"Entry": [{"title": "draft"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"{ _commits(filter: {fieldName: {_eq: "_C"}}) { cid } }"#.into(),
            // DAG-CBOR CIDv1 with the BLAKE2s-256 multihash code and digest length.
            expected_data: json!({"_commits": [{"cid": m::substring("bafy6bzace")}]}),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.retention.checkpoint")]
fn a_proof_history_collection_refuses_automatic_retention() {
    TestCase::from_actions(vec![AddCollection {
        sdl: "type Entry @proofHistory @retention(maxDepth: 2) { title: String }".into(),
        expected_error: Some(
            "@proofHistory requires a public, unencrypted LWW collection without automatic retention. Collection: Entry"
                .into(),
        ),
        ..Default::default()
    }
    .into()])
    .execute();
}

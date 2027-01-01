use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{AddCollection, PatchCollection, Request};
use integration_test::{m, test_case::TestCase};
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.retention.checkpoint")]
fn a_proof_history_collection_writes_blake2s_commits() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Entry @proofHistory { title: String note: String }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_Entry(input: {title: "draft", note: "keep"}) { title } }"#.into(),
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
        Request {
            request: r#"mutation { update_Entry(filter: {title: {_eq: "draft"}}, input: {title: "final"}) { title } }"#.into(),
            expected_data: json!({"update_Entry": [{"title": "final"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ Entry { title note } }".into(),
            expected_data: json!({"Entry": [{"title": "final", "note": "keep"}]}),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// The document is stored at the first schema version when each update reaches
/// it, and the field an update leaves out keeps its value.
#[test]
#[mantra_macros::req_test("defra.retention.checkpoint")]
fn a_proof_history_document_takes_partial_updates_after_a_schema_patch() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Entry @proofHistory { title: String note: String }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_Entry(input: [{title: "one", note: "keep one"}, {title: "two", note: "keep two"}]) { title } }"#.into(),
            expected_data: json!({"add_Entry": [{"title": "one"}, {"title": "two"}]}),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Entry/Fields/-","value":{"Name":"extra","Kind":"String"}}]"#.into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { update_Entry(filter: {title: {_eq: "one"}}, input: {title: "first"}) { title note } }"#.into(),
            expected_data: json!({"update_Entry": [{"title": "first", "note": "keep one"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { update_Entry(filter: {title: {_eq: "two"}}, input: {extra: "new"}) { title note extra } }"#.into(),
            expected_data: json!({"update_Entry": [{"title": "two", "note": "keep two", "extra": "new"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ Entry(order: {title: ASC}) { title note extra } }".into(),
            expected_data: json!({"Entry": [
                {"title": "first", "note": "keep one", "extra": null},
                {"title": "two", "note": "keep two", "extra": "new"},
            ]}),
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

#[test]
#[mantra_macros::req_test("defra.retention.checkpoint")]
fn a_proof_history_collection_refuses_dagless() {
    TestCase::from_actions(vec![AddCollection {
        sdl: "type Entry @proofHistory @dagless { title: String }".into(),
        expected_error: Some(
            "@proofHistory cannot be combined with @dagless. Collection: Entry".into(),
        ),
        ..Default::default()
    }
    .into()])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.mutation.update.same_datetime")]
fn repeating_a_timestamp_keeps_one_field_commit() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Entry { title: String stamp: DateTime }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_Entry(input: {title: "one", stamp: "2026-01-01T00:00:00Z"}) { title } }"#.into(),
            expected_data: json!({"add_Entry": [{"title": "one"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { update_Entry(filter: {title: {_eq: "one"}}, input: {stamp: "2026-01-01T00:00:00Z"}) { title } }"#.into(),
            expected_data: json!({"update_Entry": [{"title": "one"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"{ _commits(filter: {fieldName: {_eq: "stamp"}}) { fieldName } }"#.into(),
            expected_data: json!({"_commits": [{"fieldName": "stamp"}]}),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.retention.checkpoint")]
fn an_unchanged_update_commits_the_lens_value() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Entry @proofHistory { title: String note: String }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_Entry(input: {title: "one", note: "keep"}) { title } }"#.into(),
            expected_data: json!({"add_Entry": [{"title": "one"}]}),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Entry/Fields/-","value":{"Name":"migrated","Kind":"Boolean"}}]"#.into(),
            lens: Some(Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({"dst": "migrated", "value": true}),
                    path: "bin/lenses/set-default.wasm".into(),
                }]),
            }),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { update_Entry(filter: {title: {_eq: "one"}}, input: {note: "keep"}) { title } }"#.into(),
            expected_data: json!({"update_Entry": [{"title": "one"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"{ _commits(filter: {fieldName: {_eq: "migrated"}}) { fieldName } }"#.into(),
            expected_data: json!({"_commits": [{"fieldName": "migrated"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ Entry { migrated } }".into(),
            expected_data: json!({"Entry": [{"migrated": true}]}),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

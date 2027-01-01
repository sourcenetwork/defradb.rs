//! What needs commits is refused, by name, and changes nothing.

use integration_test::actions::{Actions, AddCollection, AddDoc, AddView, PatchCollection};
use serde_json::json;

use super::{add, collection, refused_request, request, run, USER};

fn definition(sdl: &str, reason: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        expected_error: Some(format!(
            "invalid @dagless collection: {reason} needs the commit history. Collection: User"
        )),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.dagless.refused")]
fn a_definition_that_needs_history_is_refused() {
    const CRDT: &str = "a CRDT other than lww, pncounter and pcounter";
    let mut actions: Vec<Actions> = [
        ("@branchable", "@branchable"),
        ("@retention(maxDepth: 2)", "@retention"),
    ]
    .map(|(directive, reason)| {
        definition(
            &format!("type User @dagless {directive} {{ name: String }}"),
            reason,
        )
    })
    .into();
    actions.extend([
        definition(
            "type User @dagless { name: String @encryptedIndex }",
            "@encryptedIndex",
        ),
        definition(
            "type User @dagless { name: String @crdt(type: text) }",
            CRDT,
        ),
        collection(USER),
        PatchCollection {
            patch: r#"[{ "op": "replace", "path": "/User/IsDagless", "value": false }]"#.into(),
            expected_error: Some("mutating IsDagless is not supported. Collection: User".into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.dagless.refused")]
fn an_operation_that_needs_commits_is_refused() {
    let needs = |operation: &str| {
        format!("collection User is @dagless: it keeps no commit history, which {operation} needs")
    };
    let encrypted = |whole: bool, fields: &[&str]| -> Actions {
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada", "age": 36 })),
            is_doc_encrypted: Some(whole),
            encrypted_fields: Some(fields.iter().map(|field| (*field).into()).collect()),
            expected_error: Some(needs("field encryption")),
            ..Default::default()
        }
        .into()
    };
    run(vec![
        collection(USER),
        add("User", "john", json!({ "name": "John", "age": 21 })),
        encrypted(true, &[]),
        encrypted(false, &["name"]),
        refused_request(
            r#"query { User(cid: "bafyreiciz2hrrmt7ritk5gf5fyruw46v2tfhq5dc7qto4wgpzluben2smu") { name } }"#,
            &needs("a read at a commit"),
        ),
        refused_request(
            "query { User(cid: []) { name } }",
            &needs("a read at a commit"),
        ),
        refused_request(
            r#"query { _documentArrivals(collection: "User") { entries { docID } } }"#,
            &needs("_documentArrivals"),
        ),
        refused_request(
            r#"query { _documentUpdates(collection: "User") { entries { docID } } }"#,
            &needs("_documentUpdates"),
        ),
        request(
            "query { User { name } }",
            json!({ "User": [{ "name": "John" }] }),
        ),
    ]);
}

/// A downsampled view rolls up every version of its source's documents.
#[test]
#[mantra_macros::req_test("defra.dagless.refused")]
fn a_downsampled_view_of_it_is_refused() {
    run(vec![
        collection("type Metric @dagless { label: String ts: DateTime value: Int @immutable }"),
        AddView {
            query: "Metric { label ts value }".into(),
            sdl: r#"type Rollup @downsample(interval: "1000ms", timeField: "ts") {
                label: String
                source_doc_id: String
                source_height: Int
                window_start: DateTime
                window_end: DateTime
                count: Int
                sum: Int
                avg: Float
                min: Int
                max: Int
            }"#
            .into(),
            expected_error: Some(
                "collection Metric is @dagless: it keeps no commit history, which a downsampled view needs"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
    ]);
}

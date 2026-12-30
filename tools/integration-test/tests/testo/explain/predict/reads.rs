//! Prediction-mode reads the plan resolves before scanning: relation
//! children, `_docID` filters, CIDs, and requests past the probe cap.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{Actions, AddCollection, AddDACPolicy, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn collection(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

fn add(collection: &str, doc: Value, capture: Option<(&str, &str)>) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        common: Common {
            capture: capture.map_or_else(Default::default, |(name, path)| captures([(name, path)])),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn add_many(collection: &str, count: usize) -> Actions {
    AddDoc {
        collection: collection.into(),
        docs: Some(
            (0..count)
                .map(|n| json!({ "name": format!("user-{n}") }))
                .collect(),
        ),
        ..Default::default()
    }
    .into()
}

fn predicts(request: Text, prediction: Value) -> Actions {
    Request {
        request,
        expected_data: json!({ "explain": m::object(json!({ "prediction": prediction })) }),
        ..Default::default()
    }
    .into()
}

fn rows(rows: u64, fields_per_doc: u64, bounded: bool) -> Value {
    json!({
        "rowsScanned": rows,
        "docFetches": rows,
        "fieldFetches": rows * fields_per_doc,
        "indexFetches": 0,
        "indexes": [],
        "bounded": bounded,
    })
}

const AUTHORS: &str = "type Author { name: String published: [Book] } \
                       type Book { name: String author: Author }";

#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn relation_children_predict_their_target_collection() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(vec![
            collection(AUTHORS),
            add("Author", json!({ "name": "A" }), Some(("author", "/docID"))),
            add("Author", json!({ "name": "B" }), None),
            Request {
                request: Text::concat([
                    Text::from(r#"mutation { add_Book(input: {name: "Book", author: ""#),
                    Text::reference("author"),
                    Text::from(r#""}) { name } }"#),
                ]),
                expected_data: json!({ "add_Book": [{ "name": "Book" }] }),
                ..Default::default()
            }
            .into(),
            // Two authors, then the one book once for the one-to-many child.
            predicts(
                r#"query @explain(type: predict) { Author { name published { name } } }"#.into(),
                json!({
                    "rowsScanned": 3,
                    "docFetches": 3,
                    "fieldFetches": 5,
                    "indexFetches": 0,
                    "indexes": [],
                    "bounded": false,
                }),
            ),
            // One book, then the two authors for the one-to-one child.
            predicts(
                r#"query @explain(type: predict) { Book { name author { name } } }"#.into(),
                json!({
                    "rowsScanned": 3,
                    "docFetches": 3,
                    "fieldFetches": 5,
                    "indexFetches": 0,
                    "indexes": [],
                    "bounded": false,
                }),
            ),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn doc_id_filter_predicts_a_point_read() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(vec![
            collection("type User { name: String age: Int }"),
            add(
                "User",
                json!({ "name": "A", "age": 1 }),
                Some(("doc", "/docID")),
            ),
            add("User", json!({ "name": "B", "age": 2 }), None),
            add("User", json!({ "name": "C", "age": 3 }), None),
            predicts(
                Text::concat([
                    Text::from(r#"query @explain(type: predict) { User(filter: {_docID: {_eq: ""#),
                    Text::reference("doc"),
                    Text::from(r#""}}) { name } }"#),
                ]),
                rows(1, 2, false),
            ),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn cid_predicts_one_version_read() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(vec![
            collection("type User { name: String age: Int }"),
            add(
                "User",
                json!({ "name": "A", "age": 1 }),
                Some(("doc", "/docID")),
            ),
            add("User", json!({ "name": "B", "age": 2 }), None),
            Request {
                request: Text::concat([
                    Text::from(r#"query { User(docID: [""#),
                    Text::reference("doc"),
                    Text::from(r#""]) { _version { cid } } }"#),
                ]),
                common: Common {
                    capture: captures([("cid", "/data/User/0/_version/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            predicts(
                Text::concat([
                    Text::from(r#"query @explain(type: predict) { User(cid: ""#),
                    Text::reference("cid"),
                    Text::from(r#"") { name } }"#),
                ]),
                rows(1, 2, false),
            ),
            predicts(
                Text::concat([
                    Text::from(r#"query @explain(type: predict) { User(docID: [], cid: ""#),
                    Text::reference("cid"),
                    Text::from(r#"") { name } }"#),
                ]),
                rows(1, 2, false),
            ),
        ])
    }
    .execute();
}

/// A collection CID of a branchable collection, read without a DocID,
/// returns every document visible at that state, so it predicts a
/// collection scan.
#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn a_branchable_collection_cid_predicts_a_scan() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(vec![
            collection("type User @branchable { name: String }"),
            add("User", json!({ "name": "A" }), None),
            add("User", json!({ "name": "B" }), None),
            Request {
                request: r#"query { _commits(filter: {fieldName: {_eq: null}}) { cid } }"#.into(),
                common: Common {
                    capture: captures([("cid", "/data/_commits/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            predicts(
                Text::concat([
                    Text::from(r#"query @explain(type: predict) { User(cid: ""#),
                    Text::reference("cid"),
                    Text::from(r#"") { name } }"#),
                ]),
                rows(2, 1, false),
            ),
            predicts(
                Text::concat([
                    Text::from(r#"query @explain(type: predict) { User(docID: [], cid: ""#),
                    Text::reference("cid"),
                    Text::from(r#"") { name } }"#),
                ]),
                rows(2, 1, false),
            ),
        ])
    }
    .execute();
}

/// A document's own CID on a branchable collection reads that one document,
/// so it predicts one point read, not a scan.
#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn a_branchable_document_cid_predicts_one_read() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(vec![
            collection("type User @branchable { name: String }"),
            add("User", json!({ "name": "A" }), Some(("doc", "/docID"))),
            add("User", json!({ "name": "B" }), None),
            Request {
                request: Text::concat([
                    Text::from(r#"query { User(docID: [""#),
                    Text::reference("doc"),
                    Text::from(r#""]) { _version { cid } } }"#),
                ]),
                common: Common {
                    capture: captures([("cid", "/data/User/0/_version/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from(r#"query { User(cid: ""#),
                    Text::reference("cid"),
                    Text::from(r#"") { name } }"#),
                ]),
                expected_data: json!({ "User": [{ "name": "A" }] }),
                ..Default::default()
            }
            .into(),
            predicts(
                Text::concat([
                    Text::from(r#"query @explain(type: predict) { User(cid: ""#),
                    Text::reference("cid"),
                    Text::from(r#"") { name } }"#),
                ]),
                rows(1, 1, false),
            ),
        ])
    }
    .execute();
}

/// A scan past the probe cap reports the cap and `bounded`; two scans of
/// one request add up, each under the cap.
#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn scans_stop_at_the_probe_cap_and_add_up() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(vec![
            collection("type User { name: String } type Small { name: String }"),
            add_many("User", 1025),
            add_many("Small", 600),
            predicts(
                r#"query @explain(type: predict) { User { name } }"#.into(),
                rows(1024, 1, true),
            ),
            predicts(
                r#"query @explain(type: predict) { A: Small { name } B: Small { name } }"#.into(),
                rows(1200, 1, false),
            ),
        ])
    }
    .execute();
}

/// A collection under a document policy reports the cap instead of a count
/// over documents the caller may not read.
#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn a_policy_collection_reports_the_cap() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(vec![
            AddDACPolicy {
                policy: r#"
description: A Policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - expr: reader
    name: read
  - name: update
  relations:
  - name: reader
    types:
    - actor
"#
                .into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from(r#"type User @policy(id: ""#),
                    Text::reference("policy"),
                    Text::from(r#"", resource: "users") { name: String }"#),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "hidden" })),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            predicts(
                r#"query @explain(type: predict) { User { name } }"#.into(),
                rows(1024, 1, true),
            ),
        ])
    }
    .execute();
}

/// Point reads stop at the probe cap like any scan: 1025 unique document IDs
/// report the cap with `bounded`, exactly 1024 do not. The IDs need not exist.
#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn point_reads_stop_at_the_probe_cap() {
    let ids = |count: usize| -> String {
        (0..count)
            .map(|n| format!(r#""bae-{n:08x}-0000-4000-8000-000000000000""#))
            .collect::<Vec<_>>()
            .join(", ")
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(vec![
            collection("type User { name: String }"),
            predicts(
                format!(
                    "query @explain(type: predict) {{ User(docID: [{}]) {{ name }} }}",
                    ids(1025)
                )
                .into(),
                rows(1024, 1, true),
            ),
            predicts(
                format!(
                    "query @explain(type: predict) {{ User(docID: [{}]) {{ name }} }}",
                    ids(1024)
                )
                .into(),
                rows(1024, 1, false),
            ),
        ])
    }
    .execute();
}

/// Without a CID, an empty ID list takes precedence over filters and visibility.
#[test]
#[mantra_macros::req_test("defra.explain.predict")]
fn an_empty_cid_list_predicts_no_reads() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(vec![
            collection("type User { name: String }"),
            add("User", json!({ "name": "A" }), None),
            add("User", json!({ "name": "B" }), None),
            Request {
                request: r#"query { User(cid: []) { name } }"#.into(),
                expected_data: json!({ "User": [] }),
                ..Default::default()
            }
            .into(),
            predicts(
                r#"query @explain(type: predict) { User(cid: []) { name } }"#.into(),
                rows(0, 1, false),
            ),
            predicts(
                r#"query @explain(type: predict) { User(docID: []) { name } }"#.into(),
                rows(0, 1, false),
            ),
            predicts(
                r#"query @explain(type: predict) { User(docID: [], showDeleted: true) { name } }"#
                    .into(),
                rows(0, 1, false),
            ),
            predicts(
                r#"query @explain(type: predict) { User(docID: [], filter: {_docID: {_eq: "bae-00000000-0000-4000-8000-000000000000"}}) { name } }"#.into(),
                rows(0, 1, false),
            ),
        ])
    }
    .execute();
}

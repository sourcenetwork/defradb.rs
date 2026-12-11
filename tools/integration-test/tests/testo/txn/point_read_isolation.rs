//! An explicit read-write transaction that reads an existing document via
//! `docID`, `filter: {_docID: {_eq: ...}}` (flat or top-level aggregate), an
//! index-backed filter/order/`groupBy` query, or deletion-marker checks on a
//! collection scan records the required point read and conflicts at commit if
//! a concurrent transaction updates or deletes it
//! (`defra.txn.isolation.point-read-conflict`).

use integration_test::actions::{Actions, AddCollection, AddDoc, Request, TxnBegin, TxnCommit};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

const SDL: &str = "type IsolationProbe { key: String @index(unique: true) n: Int }";
const UNINDEXED_SDL: &str = "type UnindexedProbe { key: String n: Int }";
const JSON_SDL: &str = "type JsonProbe { key: String meta: JSON n: Int }";
const RELATION_SDL: &str = r#"
    type RelAuthor { name: String books: [RelBook] }
    type RelBook { key: String n: Int author: RelAuthor }
"#;
const CONFLICT: &str = "transaction conflict. Please retry";

fn setup() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: SDL.into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_IsolationProbe(input: {key: "a", n: 1}) { _docID } }"#
                .into(),
            common: Common {
                capture: captures([("doc_a", "/data/add_IsolationProbe/0/_docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_IsolationProbe(input: {key: "b", n: 1}) { _docID } }"#
                .into(),
            common: Common {
                capture: captures([("doc_b", "/data/add_IsolationProbe/0/_docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn setup_unindexed() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: UNINDEXED_SDL.into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_UnindexedProbe(input: {key: "a", n: 1}) { _docID } }"#
                .into(),
            common: Common {
                capture: captures([("doc_a", "/data/add_UnindexedProbe/0/_docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_UnindexedProbe(input: {key: "b", n: 1}) { _docID } }"#
                .into(),
            common: Common {
                capture: captures([("doc_b", "/data/add_UnindexedProbe/0/_docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn read_a_write_b_concurrent_update_a_expect(
    read_query: Text,
    expected_read: serde_json::Value,
) -> Vec<Actions> {
    let mut actions = setup();
    actions.extend([
        TxnBegin::default().into(),
        Request {
            request: read_query,
            txn: Some(0),
            expected_data: expected_read,
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_IsolationProbe(docID: ""#),
                Text::reference("doc_b"),
                Text::from(r#"", input: {n: 2}) { _docID } }"#),
            ]),
            txn: Some(0),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_IsolationProbe(docID: ""#),
                Text::reference("doc_a"),
                Text::from(r#"", input: {n: 10}) { _docID } }"#),
            ]),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            expected_error: Some(CONFLICT.to_owned()),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { IsolationProbe(order: {key: ASC}) { key n } }".into(),
            expected_data: json!({
                "IsolationProbe": [
                    { "key": "a", "n": 10 },
                    { "key": "b", "n": 1 },
                ]
            }),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

fn unindexed_read_a_write_b_concurrent_update_a_expect(
    read_query: Text,
    expected_read: serde_json::Value,
) -> Vec<Actions> {
    let mut actions = setup_unindexed();
    actions.extend([
        TxnBegin::default().into(),
        Request {
            request: read_query,
            txn: Some(0),
            expected_data: expected_read,
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_UnindexedProbe(docID: ""#),
                Text::reference("doc_b"),
                Text::from(r#"", input: {n: 2}) { _docID } }"#),
            ]),
            txn: Some(0),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_UnindexedProbe(docID: ""#),
                Text::reference("doc_a"),
                Text::from(r#"", input: {n: 10}) { _docID } }"#),
            ]),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            expected_error: Some(CONFLICT.to_owned()),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { UnindexedProbe(order: {key: ASC}) { key n } }".into(),
            expected_data: json!({
                "UnindexedProbe": [
                    { "key": "a", "n": 10 },
                    { "key": "b", "n": 1 },
                ]
            }),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

fn read_a_write_b_concurrent_update_a(read_query: Text) -> Vec<Actions> {
    read_a_write_b_concurrent_update_a_expect(read_query, json!({ "IsolationProbe": [{ "n": 1 }] }))
}

fn read_a_write_b_concurrent_delete_a(
    read_query: Text,
    expected_read: serde_json::Value,
) -> Vec<Actions> {
    let mut actions = setup();
    actions.extend([
        TxnBegin::default().into(),
        Request {
            request: read_query,
            txn: Some(0),
            expected_data: expected_read,
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_IsolationProbe(docID: ""#),
                Text::reference("doc_b"),
                Text::from(r#"", input: {n: 2}) { _docID } }"#),
            ]),
            txn: Some(0),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { delete_IsolationProbe(docID: ""#),
                Text::reference("doc_a"),
                Text::from(r#"") { _docID } }"#),
            ]),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            expected_error: Some(CONFLICT.to_owned()),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { IsolationProbe(order: {key: ASC}) { key n } }".into(),
            expected_data: json!({
                "IsolationProbe": [
                    { "key": "b", "n": 1 },
                ]
            }),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn doc_id_arg_read_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { IsolationProbe(docID: ""#),
        Text::reference("doc_a"),
        Text::from(r#"") { n } }"#),
    ]);
    TestCase::from_actions(read_a_write_b_concurrent_update_a(query)).execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn doc_id_list_arg_read_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { IsolationProbe(docID: [""#),
        Text::reference("doc_a"),
        Text::from(r#""]) { n } }"#),
    ]);
    TestCase::from_actions(read_a_write_b_concurrent_update_a(query)).execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn doc_id_eq_filter_read_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { IsolationProbe(filter: {_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}) { n } }"#),
    ]);
    TestCase::from_actions(read_a_write_b_concurrent_update_a(query)).execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn doc_id_eq_filter_with_limit_read_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { IsolationProbe(filter: {_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}, limit: 1) { n } }"#),
    ]);
    TestCase::from_actions(read_a_write_b_concurrent_update_a(query)).execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn doc_id_eq_in_and_filter_read_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { IsolationProbe(filter: {_and: [{_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}, {n: {_gt: 0}}]}, limit: 1) { n } }"#),
    ]);
    TestCase::from_actions(read_a_write_b_concurrent_update_a(query)).execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn unique_index_eq_filter_read_conflicts_with_concurrent_update() {
    let query =
        Text::from(r#"query { IsolationProbe(filter: {key: {_eq: "a"}}, limit: 1) { n } }"#);
    TestCase::from_actions(read_a_write_b_concurrent_update_a(query)).execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn unique_index_eq_filter_read_conflicts_with_concurrent_delete() {
    let query =
        Text::from(r#"query { IsolationProbe(filter: {key: {_eq: "a"}}, limit: 1) { n } }"#);
    TestCase::from_actions(read_a_write_b_concurrent_delete_a(
        query,
        json!({ "IsolationProbe": [{ "n": 1 }] }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn top_level_aggregate_doc_id_eq_filter_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { SUM(IsolationProbe: {field: n, filter: {_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}}) }"#),
    ]);
    TestCase::from_actions(read_a_write_b_concurrent_update_a_expect(
        query,
        json!({ "SUM": 1 }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn unindexed_top_level_count_doc_id_eq_filter_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { COUNT(UnindexedProbe: {filter: {_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}}) }"#),
    ]);
    TestCase::from_actions(unindexed_read_a_write_b_concurrent_update_a_expect(
        query,
        json!({ "COUNT": 1 }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn unindexed_top_level_sum_doc_id_eq_filter_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { SUM(UnindexedProbe: {field: n, filter: {_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}}) }"#),
    ]);
    TestCase::from_actions(unindexed_read_a_write_b_concurrent_update_a_expect(
        query,
        json!({ "SUM": 1 }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn top_level_aggregate_indexed_or_filter_conflicts_with_concurrent_update() {
    let query = Text::from(
        r#"query { SUM(IsolationProbe: {field: n, filter: {_or: [{key: {_eq: "a"}}, {key: {_eq: "b"}}]}}) }"#,
    );
    TestCase::from_actions(read_a_write_b_concurrent_update_a_expect(
        query,
        json!({ "SUM": 2 }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn group_by_indexed_filter_conflicts_with_concurrent_update() {
    let query = Text::from(
        r#"query { IsolationProbe(filter: {key: {_eq: "a"}}, groupBy: [n]) { n cnt: COUNT(GROUP: {}) } }"#,
    );
    TestCase::from_actions(read_a_write_b_concurrent_update_a_expect(
        query,
        json!({ "IsolationProbe": [{ "n": 1, "cnt": 1 }] }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn non_indexed_filter_with_indexed_order_conflicts_with_concurrent_update() {
    let query = Text::from(
        r#"query { IsolationProbe(filter: {n: {_eq: 1}}, order: {key: ASC}) { key n } }"#,
    );
    TestCase::from_actions(read_a_write_b_concurrent_update_a_expect(
        query,
        json!({
            "IsolationProbe": [
                { "key": "a", "n": 1 },
                { "key": "b", "n": 1 },
            ]
        }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn collection_scan_read_conflicts_with_concurrent_delete() {
    let query = Text::from(r#"query { IsolationProbe(filter: {n: {_eq: 1}}) { n } }"#);
    TestCase::from_actions(read_a_write_b_concurrent_delete_a(
        query,
        json!({ "IsolationProbe": [{ "n": 1 }, { "n": 1 }] }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn show_deleted_doc_id_eq_read_conflicts_with_concurrent_delete() {
    let query = Text::concat([
        Text::from(r#"query { IsolationProbe(filter: {_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}, showDeleted: true) { n _deleted } }"#),
    ]);
    TestCase::from_actions(read_a_write_b_concurrent_delete_a(
        query,
        json!({ "IsolationProbe": [{ "n": 1, "_deleted": false }] }),
    ))
    .execute();
}

fn setup_json() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: JSON_SDL.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "JsonProbe".into(),
            doc_map: Some(json!({ "key": "a", "meta": { "k": "v" }, "n": 1 })),
            common: Common {
                capture: captures([("doc_a", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "JsonProbe".into(),
            doc_map: Some(json!({ "key": "b", "meta": { "k": "v" }, "n": 1 })),
            common: Common {
                capture: captures([("doc_b", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn json_read_a_write_b_concurrent_update_a_expect(
    read_query: Text,
    expected_read: serde_json::Value,
) -> Vec<Actions> {
    let mut actions = setup_json();
    actions.extend([
        TxnBegin::default().into(),
        Request {
            request: read_query,
            txn: Some(0),
            expected_data: expected_read,
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_JsonProbe(docID: ""#),
                Text::reference("doc_b"),
                Text::from(r#"", input: {n: 2}) { _docID } }"#),
            ]),
            txn: Some(0),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_JsonProbe(docID: ""#),
                Text::reference("doc_a"),
                Text::from(r#"", input: {n: 10}) { _docID } }"#),
            ]),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            expected_error: Some(CONFLICT.to_owned()),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { JsonProbe(order: {key: ASC}) { key n } }".into(),
            expected_data: json!({
                "JsonProbe": [
                    { "key": "a", "n": 10 },
                    { "key": "b", "n": 1 },
                ]
            }),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn doc_id_eq_with_json_conjunct_in_and_filter_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { JsonProbe(filter: {_and: [{_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}, {meta: {k: {_eq: "v"}}}]}) { n } }"#),
    ]);
    TestCase::from_actions(json_read_a_write_b_concurrent_update_a_expect(
        query,
        json!({ "JsonProbe": [{ "n": 1 }] }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn doc_id_eq_with_non_matching_json_conjunct_in_and_filter_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { JsonProbe(filter: {_and: [{_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}, {meta: {k: {_eq: "other"}}}]}) { n } }"#),
    ]);
    TestCase::from_actions(json_read_a_write_b_concurrent_update_a_expect(
        query,
        json!({ "JsonProbe": [] }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn doc_id_eq_with_nested_and_json_conjunct_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { JsonProbe(filter: {_and: [{_and: [{_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}]}, {meta: {k: {_eq: "v"}}}]}) { n } }"#),
    ]);
    TestCase::from_actions(json_read_a_write_b_concurrent_update_a_expect(
        query,
        json!({ "JsonProbe": [{ "n": 1 }] }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn top_level_count_doc_id_eq_with_json_conjunct_in_and_filter_conflicts_with_concurrent_update() {
    let query = Text::concat([
        Text::from(r#"query { COUNT(JsonProbe: {filter: {_and: [{_docID: {_eq: ""#),
        Text::reference("doc_a"),
        Text::from(r#""}}, {meta: {k: {_eq: "v"}}}]}}) }"#),
    ]);
    TestCase::from_actions(json_read_a_write_b_concurrent_update_a_expect(
        query,
        json!({ "COUNT": 1 }),
    ))
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.isolation.point-read-conflict")]
fn doc_id_eq_with_relation_conjunct_in_and_filter_conflicts_with_concurrent_update() {
    let actions = vec![
        AddCollection {
            sdl: RELATION_SDL.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "RelAuthor".into(),
            doc_map: Some(json!({ "name": "alice" })),
            common: Common {
                capture: captures([("author_a", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "RelBook".into(),
            doc_map: Some(json!({ "key": "a", "n": 1, "author": m::r("author_a") })),
            common: Common {
                capture: captures([("doc_a", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "RelBook".into(),
            doc_map: Some(json!({ "key": "b", "n": 1, "author": m::r("author_a") })),
            common: Common {
                capture: captures([("doc_b", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // Verify non-matching relation conjunct still filters out doc_a.
        Request {
            request: Text::concat([
                Text::from(r#"query { RelBook(filter: {_and: [{_docID: {_eq: ""#),
                Text::reference("doc_a"),
                Text::from(r#""}}, {author: {name: {_eq: "bob"}}}]}) { n } }"#),
            ]),
            expected_data: json!({ "RelBook": [] }),
            ..Default::default()
        }
        .into(),
        TxnBegin::default().into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { RelBook(filter: {_and: [{_docID: {_eq: ""#),
                Text::reference("doc_a"),
                Text::from(r#""}}, {author: {name: {_eq: "alice"}}}]}) { n } }"#),
            ]),
            txn: Some(0),
            expected_data: json!({ "RelBook": [{ "n": 1 }] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_RelBook(docID: ""#),
                Text::reference("doc_b"),
                Text::from(r#"", input: {n: 2}) { _docID } }"#),
            ]),
            txn: Some(0),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_RelBook(docID: ""#),
                Text::reference("doc_a"),
                Text::from(r#"", input: {n: 10}) { _docID } }"#),
            ]),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            expected_error: Some(CONFLICT.to_owned()),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { RelBook(order: {key: ASC}) { key n } }".into(),
            expected_data: json!({
                "RelBook": [
                    { "key": "a", "n": 10 },
                    { "key": "b", "n": 1 },
                ]
            }),
            ..Default::default()
        }
        .into(),
    ];
    TestCase::from_actions(actions).execute();
}

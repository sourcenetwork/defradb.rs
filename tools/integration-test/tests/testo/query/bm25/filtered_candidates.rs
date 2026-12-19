//! A narrowed BM25 must score every document its filter keeps exactly as the
//! unfiltered search scores it (#4335): a document moved into the filter, text
//! updated, a document deleted, a write earlier in the same transaction, an
//! `_in`, a null, an indexed plus a non-indexed condition, a composite prefix,
//! a unique index, and an index built during the transaction. `same` binds a
//! document's unfiltered score and requires the narrowed query's to match.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request, TxnBegin, TxnCommit};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const PLAIN: &str = r#"
type Memory {
    memory: String @fulltext
    user_id: String @index
    kind: String
}
"#;

const COMPOSITE: &str = r#"
type Memory @index(includes: [{field: "user_id"}, {field: "kind"}]) {
    memory: String @fulltext
    user_id: String
    kind: String
}
"#;

const UNIQUE: &str = r#"
type Memory {
    memory: String @fulltext
    user_id: String @index(unique: true)
    kind: String
}
"#;

fn collection(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

fn docs(docs: Value) -> Actions {
    AddDoc {
        collection: "Memory".into(),
        docs: Some(docs.as_array().unwrap().clone()),
        ..Default::default()
    }
    .into()
}

fn req(txn: Option<usize>, request: &str, expected: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        txn,
        ..Default::default()
    }
    .into()
}

fn row(memory: &str) -> Value {
    json!({ "memory": memory, "score": m::same(memory) })
}

/// Every document's score unfiltered, then `filter`'s rows with those scores.
fn compare(txn: Option<usize>, all: &[&str], filter: &str, kept: &[&str]) -> Vec<Actions> {
    let mut all: Vec<&str> = all.to_vec();
    all.sort();
    let mut kept: Vec<&str> = kept.to_vec();
    kept.sort();
    vec![
        req(
            txn,
            r#"query { Memory(order: {memory: ASC}) { memory score: BM25(query: "alpha", fields: ["memory"]) } }"#,
            json!({ "Memory": all.iter().map(|m| row(m)).collect::<Vec<_>>() }),
        ),
        req(
            txn,
            &format!(
                r#"query {{ Memory(filter: {filter}, order: {{memory: ASC}}) {{ memory score: BM25(query: "alpha", fields: ["memory"]) }} }}"#
            ),
            json!({ "Memory": kept.iter().map(|m| row(m)).collect::<Vec<_>>() }),
        ),
    ]
}

fn base() -> Value {
    json!([
        {"memory": "alpha one for u0", "user_id": "u0", "kind": "a"},
        {"memory": "alpha alpha two for u0", "user_id": "u0", "kind": "b"},
        {"memory": "alpha three for u1", "user_id": "u1", "kind": "a"},
        {"memory": "alpha four four for u1", "user_id": "u1", "kind": "b"},
        {"memory": "alpha five for u2", "user_id": "u2", "kind": "a"},
        {"memory": "beta six for u3", "user_id": "u3", "kind": "a"},
    ])
}

fn run(actions: Vec<Actions>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn update_moves_a_document_into_the_filter_and_changes_text() {
    let mut actions = vec![
        collection(PLAIN),
        docs(base()),
        req(
            None,
            r#"mutation { update_Memory(filter: {memory: {_eq: "alpha three for u1"}}, input: {user_id: "u0"}) { _docID } }"#,
            json!({"update_Memory": [{"_docID": m::doc_id()}]}),
        ),
        req(
            None,
            r#"mutation { update_Memory(filter: {memory: {_eq: "beta six for u3"}}, input: {memory: "alpha six now", user_id: "u0"}) { _docID } }"#,
            json!({"update_Memory": [{"_docID": m::doc_id()}]}),
        ),
        req(
            None,
            r#"mutation { delete_Memory(filter: {memory: {_eq: "alpha one for u0"}}) { _docID } }"#,
            json!({"delete_Memory": [{"_docID": m::doc_id()}]}),
        ),
    ];
    actions.extend(compare(
        None,
        &[
            "alpha alpha two for u0",
            "alpha three for u1",
            "alpha four four for u1",
            "alpha five for u2",
            "alpha six now",
        ],
        r#"{user_id: {_eq: "u0"}}"#,
        &[
            "alpha alpha two for u0",
            "alpha three for u1",
            "alpha six now",
        ],
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn writes_earlier_in_the_transaction_are_candidates() {
    let mut actions = vec![
        collection(PLAIN),
        docs(base()),
        TxnBegin::default().into(),
        req(
            Some(0),
            r#"mutation { create_Memory(input: {memory: "alpha new in txn", user_id: "u0"}) { _docID } }"#,
            json!({"create_Memory": [{"_docID": m::doc_id()}]}),
        ),
        req(
            Some(0),
            r#"mutation { update_Memory(filter: {memory: {_eq: "alpha five for u2"}}, input: {user_id: "u0"}) { _docID } }"#,
            json!({"update_Memory": [{"_docID": m::doc_id()}]}),
        ),
    ];
    actions.extend(compare(
        Some(0),
        &[
            "alpha one for u0",
            "alpha alpha two for u0",
            "alpha three for u1",
            "alpha four four for u1",
            "alpha five for u2",
            "beta six for u3",
            "alpha new in txn",
        ],
        r#"{user_id: {_eq: "u0"}}"#,
        &[
            "alpha one for u0",
            "alpha alpha two for u0",
            "alpha five for u2",
            "alpha new in txn",
        ],
    ));
    actions.push(
        TxnCommit {
            txn: 0,
            ..Default::default()
        }
        .into(),
    );
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn in_null_and_mixed_filters_keep_every_score() {
    let mut actions = vec![
        collection(PLAIN),
        docs(base()),
        docs(json!([{"memory": "alpha nobody", "kind": "a"}])),
    ];
    let all = [
        "alpha one for u0",
        "alpha alpha two for u0",
        "alpha three for u1",
        "alpha four four for u1",
        "alpha five for u2",
        "beta six for u3",
        "alpha nobody",
    ];
    actions.extend(compare(
        None,
        &all,
        r#"{user_id: {_in: ["u0", "u2"]}}"#,
        &[
            "alpha one for u0",
            "alpha alpha two for u0",
            "alpha five for u2",
        ],
    ));
    actions.extend(compare(
        None,
        &all,
        r#"{user_id: {_eq: null}}"#,
        &["alpha nobody"],
    ));
    actions.extend(compare(
        None,
        &all,
        r#"{user_id: {_eq: "u1"}, kind: {_eq: "b"}}"#,
        &["alpha four four for u1"],
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn composite_prefix_keeps_every_score() {
    let mut actions = vec![collection(COMPOSITE), docs(base())];
    actions.extend(compare(
        None,
        &[
            "alpha one for u0",
            "alpha alpha two for u0",
            "alpha three for u1",
            "alpha four four for u1",
            "alpha five for u2",
            "beta six for u3",
        ],
        r#"{user_id: {_eq: "u1"}}"#,
        &["alpha three for u1", "alpha four four for u1"],
    ));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn unique_index_keeps_every_score() {
    let mut actions = vec![
        collection(UNIQUE),
        docs(json!([
            {"memory": "alpha one", "user_id": "u0"},
            {"memory": "alpha alpha two", "user_id": "u1"},
            {"memory": "alpha three three", "user_id": "u2"},
            {"memory": "alpha four", "user_id": "u3"},
            {"memory": "alpha nobody"},
        ])),
    ];
    let all = [
        "alpha one",
        "alpha alpha two",
        "alpha three three",
        "alpha four",
        "alpha nobody",
    ];
    actions.extend(compare(
        None,
        &all,
        r#"{user_id: {_in: ["u0", "u2"]}}"#,
        &["alpha one", "alpha three three"],
    ));
    actions.extend(compare(
        None,
        &all,
        r#"{user_id: {_eq: null}}"#,
        &["alpha nobody"],
    ));
    run(actions);
}

/// An index created and built after a transaction began: a filtered BM25 in
/// that transaction must answer as a plain filtered query there does.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn index_created_after_the_transaction_began() {
    use integration_test::actions::shared::{IndexField, IndexSpec};
    use integration_test::actions::NewIndex;
    let mut actions: Vec<Actions> = vec![
        collection("type Memory { memory: String @fulltext user_id: String }"),
        docs(json!([
            {"memory": "alpha one", "user_id": "u0"},
            {"memory": "alpha alpha two", "user_id": "u0"},
            {"memory": "alpha three", "user_id": "u1"},
            {"memory": "alpha four four", "user_id": "u1"},
        ])),
        TxnBegin::default().into(),
        req(
            Some(0),
            r#"query { Memory(filter: {user_id: {_eq: "u0"}}, order: {memory: ASC}) { memory } }"#,
            json!({"Memory": [{"memory": "alpha alpha two"}, {"memory": "alpha one"}]}),
        ),
        NewIndex {
            collection: "Memory".into(),
            index: IndexSpec {
                name: "by_user".into(),
                unique: false,
                fields: vec![IndexField {
                    name: "user_id".into(),
                    descending: false,
                }],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        req(
            Some(0),
            r#"query { Memory(filter: {user_id: {_eq: "u0"}}, order: {memory: ASC}) { memory } }"#,
            json!({"Memory": [{"memory": "alpha alpha two"}, {"memory": "alpha one"}]}),
        ),
    ];
    actions.extend(compare(
        Some(0),
        &[
            "alpha one",
            "alpha alpha two",
            "alpha three",
            "alpha four four",
        ],
        r#"{user_id: {_eq: "u0"}}"#,
        &["alpha one", "alpha alpha two"],
    ));
    run(actions);
}

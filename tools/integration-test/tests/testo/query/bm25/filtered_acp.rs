//! What a filtered `BM25` reports of its search is the reader's own (#4335):
//! the plan's `docsScored` and `iterations` never count a document the reader
//! cannot read, in any shape of query.
//!
//! The search scores its candidates before access control, so the documents it
//! scored include ones the reader may not see; the plan therefore checks access
//! below each BM25 node, and a node under access control reports the scored rows
//! that reached it. Alice owns three `secret` documents; four more are public.
//! Bob reads only the public ones.

use integration_test::actions::{Actions, AddCollection, AddDACPolicy, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use integration_test::USER_ACP_POLICY;
use serde_json::{json, Value};

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn as_identity(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// A `Memory` collection under the user policy with `fields`, holding the
/// documents Alice creates (hers alone) and those anyone creates (public).
fn setup(fields: &str, alice: Vec<Value>, public: Vec<Value>) -> Vec<Actions> {
    let add = |docs: Vec<Value>, common: Common| -> Actions {
        AddDoc {
            collection: "Memory".into(),
            docs: Some(docs),
            common,
            ..Default::default()
        }
        .into()
    };
    vec![
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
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
                Text::from(r#"type Memory @policy(id: ""#),
                Text::reference("policy"),
                Text::from(format!(r#"", resource: "users") {{ {fields} }}"#)),
            ]),
            ..Default::default()
        }
        .into(),
        add(alice, as_identity(1)),
        add(public, Common::default()),
    ]
}

fn secrets(extra: &[(&str, &str)]) -> Vec<Value> {
    ["a", "b", "c"]
        .iter()
        .map(|name| {
            let mut doc = json!({"memory": format!("alpha {name}"), "user_id": "secret"});
            for (field, value) in extra {
                doc[field] = json!(value);
            }
            doc
        })
        .collect()
}

fn public(extra: &[(&str, &str)]) -> Vec<Value> {
    ["d", "e", "f", "g"]
        .iter()
        .map(|name| {
            let mut doc = json!({"memory": format!("alpha {name}"), "user_id": "pub"});
            for (field, value) in extra {
                doc[field] = json!(value);
            }
            doc
        })
        .collect()
}

fn explain_as(seed: u64, request: &str, node: Vec<(u64, Value)>) -> Vec<Actions> {
    // One action per node asserted: each `explain_target` skips to its node.
    node.into_iter()
        .map(|(skip, attributes)| {
            Request {
                request: request.into(),
                expected_data: m::explain_target("bm25Node", false, skip, attributes),
                common: as_identity(seed),
                ..Default::default()
            }
            .into()
        })
        .collect()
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

const FILTERED: &str = r#"query @explain(type: execute) { Memory(filter: {user_id: {_eq: "secret"}}) { memory score: BM25(query: "alpha", fields: ["memory"]) } }"#;

/// The query `user_id: secret` names Alice's three documents as candidates, all
/// of which the search scores. Bob reads none of them, and is told none was
/// scored; Alice, who owns them, is told all three.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn docs_scored_does_not_count_documents_the_reader_cannot_see() {
    let mut actions = setup(
        "memory: String @fulltext user_id: String @index",
        secrets(&[]),
        public(&[]),
    );
    actions.extend(explain_as(
        2,
        FILTERED,
        vec![(
            0,
            json!({ "docsScored": 0, "iterations": 1, "query": "alpha" }),
        )],
    ));
    actions.extend(explain_as(
        1,
        FILTERED,
        vec![(
            0,
            json!({ "docsScored": 3, "iterations": 4, "query": "alpha" }),
        )],
    ));
    run(actions);
}

/// Alice owns three documents and four are public. A `limit` of one pulls the
/// first row Bob may read and stops, so a count taken from the documents the
/// search scored would report all seven; Bob's reports the one row that reached
/// the node.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn docs_scored_under_a_limit_counts_only_what_the_reader_was_given() {
    let mut actions = setup(
        "memory: String @fulltext user_id: String @index",
        secrets(&[]),
        public(&[]),
    );
    actions.extend(explain_as(
        2,
        r#"query @explain(type: execute) { Memory(limit: 1) { memory score: BM25(query: "alpha", fields: ["memory"]) } }"#,
        vec![(
            0,
            json!({ "docsScored": 1, "iterations": 1, "query": "alpha" }),
        )],
    ));
    run(actions);
}

/// The candidates come from the `user_id` index (Alice's three), and the scan's
/// own condition on `kind` then drops them before any permission check. None
/// reaches the search, so none is reported, though all three were scored.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn docs_scored_does_not_count_documents_a_scan_condition_drops() {
    let mut actions = setup(
        "memory: String @fulltext user_id: String @index kind: String",
        secrets(&[("kind", "x")]),
        public(&[("kind", "x")]),
    );
    actions.extend(explain_as(
        2,
        r#"query @explain(type: execute) { Memory(filter: {user_id: {_eq: "secret"}, kind: {_eq: "y"}}) { memory score: BM25(query: "alpha", fields: ["memory"]) } }"#,
        vec![(
            0,
            json!({ "docsScored": 0, "iterations": 1, "query": "alpha" }),
        )],
    ));
    run(actions);
}

/// Two searches over the same documents each report for themselves: neither
/// counts the three documents Bob cannot read, whichever one found them.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn docs_scored_with_two_searches_hides_the_documents_from_both() {
    let mut actions = setup(
        "memory: String @fulltext user_id: String @index",
        secrets(&[]),
        public(&[]),
    );
    actions.extend(explain_as(
        2,
        r#"query @explain(type: execute) { Memory(filter: {user_id: {_eq: "secret"}}) { memory s1: BM25(query: "alpha", fields: ["memory"]) s2: BM25(query: "zzz", fields: ["memory"]) } }"#,
        vec![
            (
                0,
                json!({ "docsScored": 0, "iterations": 1, "query": "zzz" }),
            ),
            (
                1,
                json!({ "docsScored": 0, "iterations": 1, "query": "alpha" }),
            ),
        ],
    ));
    run(actions);
}

/// A search on a nested selection reports for the child rows that reached it. A
/// file's five functions mention `handle`; Alice owns three of them and Bob
/// reads the other two, so Bob's count is two, not the five the child's search
/// scored. (A path through the relation is what makes the nested search score
/// before the plan runs; a direct field's scores are worked out per parent
/// afterwards, and the plan's search holds none.)
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn docs_scored_in_a_nested_selection_counts_only_what_the_reader_was_given() {
    let function = |name: &str, common: Common| -> Actions {
        AddDoc {
            collection: "Function".into(),
            doc_map: Some(json!({ "name": format!("handle {name}"), "_fileID": m::r("file") })),
            common,
            ..Default::default()
        }
        .into()
    };
    let actions: Vec<Actions> = vec![
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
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
                Text::from(
                    r#"type File { name: String @fulltext functions: [Function] }
                    type Function @policy(id: ""#,
                ),
                Text::reference("policy"),
                Text::from(
                    r#"", resource: "users") { name: String @fulltext file: File @primary }"#,
                ),
            ]),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "File".into(),
            doc_map: Some(json!({ "name": "auth.rs" })),
            common: Common {
                capture: captures([("file", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        function("a", as_identity(1)),
        function("b", as_identity(1)),
        function("c", as_identity(1)),
        function("d", Common::default()),
        function("e", Common::default()),
    ];
    let mut actions = actions;
    actions.extend(explain_as(
        2,
        r#"query @explain(type: execute) { File { name functions { name score: BM25(query: "handle", fields: ["name", "file.name"]) } } }"#,
        vec![(
            0,
            json!({ "docsScored": 2, "iterations": 3, "query": "handle" }),
        )],
    ));
    run(actions);
}

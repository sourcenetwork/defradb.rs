//! A graph-only similarity query (`includePending: false`) leaves out the
//! writes a DISKANN index keeps pending, and is refused where the vector index
//! does not answer it. Rust-only: Go has neither the option nor DISKANN.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, NewNode, Request, SubscriptionRequest,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const TRAIN_DOCS: usize = 1_024;

/// Wider than the graph the training documents build.
const WIDE_PAGE: usize = 1_100;

/// One wider than the 4096-candidate budget a routed search widens to.
const WIDER_THAN_THE_BUDGET: usize = 4_097;

/// Keep the write made after the node opened out of the graph: the sweep's
/// start run is before that write exists, and the drain and the next sweep are
/// pushed past any test's lifetime.
const NO_SWEEP_MS: u64 = 24 * 60 * 60 * 1_000;

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// The HTTP handler runs the open check; the in-process client opens a
/// subscription without passing through it.
const SUBSCRIPTION_CLIENTS: &[ClientType] = &[ClientType::RustHttp];

const DISKANN_SDL: &str = r#"
    type User {
        name: String
        vector: [Float32!] @index(vector: {
            dimensions: 2,
            diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
        })
    }
"#;

const DEFERRED_DISKANN_SDL: &str = r#"
    type User {
        name: String
        vector: [Float32!] @index(vector: {
            dimensions: 2,
            maintenance: DEFERRED,
            diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
        })
    }
"#;

/// A `User` whose `Book` target carries a DISKANN index, reached through a
/// `_join`: the join names its collection outright rather than a relation
/// field, which is the case the open check has to resolve.
const USERS_AND_BOOKS_SDL: &str = r#"
    type User {
        name: String
    }
    type Book {
        name: String
        vector: [Float32!] @index(vector: {
            dimensions: 2,
            diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
        })
    }
"#;

const UNROUTED_ERROR: &str = "_similarity on vector with 'includePending: false' must be answered \
     from its vector index: order by that similarity alone, descending, with a limit, no filter \
     and no showDeleted";

fn collection(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

fn add(name: &str, vector: Value) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": name, "vector": vector })),
        ..Default::default()
    }
    .into()
}

/// One document in the index and one write after it, the sweep pushed past any
/// test's lifetime, for a refusal decided from the index description alone.
fn indexed_with_a_pending_write() -> Vec<Actions> {
    vec![
        NewNode {
            deferred_index_sweep_ms: Some(NO_SWEEP_MS),
            vector_index_sweep_ms: Some(NO_SWEEP_MS),
            ..Default::default()
        }
        .into(),
        collection(DISKANN_SDL),
        add("graph-near", json!([0.9, 0.1])),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "pending-near", "vector": [1.0, 0.0] })),
            common: Common {
                capture: captures([("pendingNear", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// Enough documents to train the index, `graph-near` the nearest of them to
/// `[1, 0]`, then `pending-near`, which stays pending after training.
fn trained_with_a_pending_write() -> Vec<Actions> {
    let training_docs: Vec<_> = (0..TRAIN_DOCS)
        .map(|index| {
            let (name, vector) = if index == 0 {
                ("graph-near".to_string(), json!([0.9, 0.1]))
            } else {
                (format!("graph-far-{index}"), json!([0.0, 1.0]))
            };
            json!({ "name": name, "vector": vector })
        })
        .collect();
    vec![
        NewNode {
            deferred_index_sweep_ms: Some(NO_SWEEP_MS),
            vector_index_sweep_ms: Some(NO_SWEEP_MS),
            ..Default::default()
        }
        .into(),
        collection(DISKANN_SDL),
        AddDoc {
            collection: "User".into(),
            docs: Some(training_docs),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "pending-near", "vector": [1.0, 0.0] })),
            common: Common {
                capture: captures([("pendingNear", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// The `limit` nearest to `[1, 0]`; `selector` goes inside `SIMILARITY`.
fn nearest(selector: &str, limit: usize, expected: Value) -> Actions {
    Request {
        request: format!(
            "query {{ User(order: {{_alias: {{sim: DESC}}}}, limit: {limit}) {{ name sim: SIMILARITY(vector: {{vector: [1, 0]{selector}}}) }} }}"
        )
        .into(),
        expected_data: json!({ "User": expected }),
        ..Default::default()
    }
    .into()
}

fn nearest_eventually(selector: &str, limit: usize, expected: Value) -> Actions {
    let mut request = nearest(selector, limit, expected);
    if let Actions::Request(request) = &mut request {
        request.common.eventually = Some(Eventually::default());
    }
    request
}

fn graph_near() -> Value {
    json!({
        "name": "graph-near",
        "sim": m::similarity_score("COSINE", json!([0.9, 0.1]), json!([1, 0])),
    })
}

fn pending_near() -> Value {
    json!({
        "name": "pending-near",
        "sim": m::similarity_score("COSINE", json!([1, 0]), json!([1, 0])),
    })
}

fn holds(name: &str) -> Value {
    m::first_where("name", name, m::object(json!({ "name": name })))
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn run_over(id: &'static str, clients: &'static [ClientType], actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(clients),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.skips_pending")]
fn graph_only_similarity_skips_pending_writes() {
    let mut actions = trained_with_a_pending_write();
    actions.extend([
        nearest("", 1, json!([pending_near()])),
        nearest(", includePending: true", 1, json!([pending_near()])),
        nearest(", includePending: false", 1, json!([graph_near()])),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A page wider than the graph is not filled from the pending write: not by
/// the engine's exact staging scan, and not by the collection scan.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.skips_pending")]
fn a_graph_only_page_the_graph_cannot_fill_stays_short() {
    let mut actions = trained_with_a_pending_write();
    actions.extend([
        nearest("", WIDE_PAGE, holds("pending-near")),
        nearest(
            ", includePending: false",
            WIDE_PAGE,
            m::all(json!([m::not(holds("pending-near")), holds("graph-near")])),
        ),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A page wider than the candidate budget still searches the graph, at the
/// budget, rather than handing the page to the collection.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.skips_pending")]
fn a_graph_only_page_wider_than_the_budget_searches_the_graph() {
    let mut actions = trained_with_a_pending_write();
    actions.push(nearest(
        ", includePending: false",
        WIDER_THAN_THE_BUDGET,
        m::all(json!([m::not(holds("pending-near")), holds("graph-near")])),
    ));
    run(integration_test::scenario_id!(), actions);
}

/// Before training every vector is in the exact staging set and nothing is
/// pending, so a graph-only query misses nothing the default finds: it reads
/// every vector, and the collection still tops the page up with a document
/// that has none.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.skips_pending")]
fn a_graph_only_query_on_an_untrained_index_misses_no_document() {
    let page = json!([
        graph_near(),
        { "name": "far", "sim": m::similarity_score("COSINE", json!([0.0, 1.0]), json!([1, 0])) },
        { "name": "novec", "sim": Value::Null },
    ]);
    run(
        integration_test::scenario_id!(),
        vec![
            collection(DISKANN_SDL),
            add("graph-near", json!([0.9, 0.1])),
            add("far", json!([0.0, 1.0])),
            add("novec", Value::Null),
            nearest("", 3, page.clone()),
            nearest(", includePending: false", 3, page),
        ],
    );
}

/// A deferred index's backlog is pending even before its DISKANN engine has a
/// graph. A graph-only page reads the staging set and stays short rather than
/// reading the collection, which would include the backlog and documents with
/// no vector.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.skips_pending")]
fn a_graph_only_query_on_an_untrained_deferred_index_stays_short() {
    run(
        integration_test::scenario_id!(),
        vec![
            collection(DEFERRED_DISKANN_SDL),
            add("graph-near", json!([0.9, 0.1])),
            add("far", json!([0.0, 1.0])),
            add("novec", Value::Null),
            nearest_eventually(
                ", includePending: false",
                3,
                json!([
                    graph_near(),
                    { "name": "far", "sim": m::similarity_score("COSINE", json!([0.0, 1.0]), json!([1, 0])) },
                ]),
            ),
        ],
    );
}

/// A CID query executes historical documents without planning, so a graph-only
/// one must be refused before exact scoring can read the pending write.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.answered_by_the_index")]
fn a_graph_only_cid_query_on_a_vector_index_is_refused() {
    let mut actions = indexed_with_a_pending_write();
    actions.extend([
        Request {
            request: Text::concat([
                Text::from(r#"query { User(docID: ""#),
                Text::reference("pendingNear"),
                Text::from(r#"") { _version { cid } } }"#),
            ]),
            common: Common {
                capture: captures([("pendingNearCID", "/data/User/0/_version/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { User(docID: ""#),
                Text::reference("pendingNear"),
                Text::from(r#"", cid: ""#),
                Text::reference("pendingNearCID"),
                Text::from(
                    r#"", order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }"#,
                ),
            ]),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// Scoring documents exactly would read the pending writes, so a graph-only
/// query the index does not answer is refused rather than run.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.answered_by_the_index")]
fn a_graph_only_query_the_index_does_not_answer_is_refused() {
    let refused = |request: &str| -> Actions {
        Request {
            request: request.into(),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into()
    };
    run(
        integration_test::scenario_id!(),
        vec![
            collection(DISKANN_SDL),
            add("graph-near", json!([0.9, 0.1])),
            refused(
                "query { User(order: {_alias: {sim: DESC}}) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }",
            ),
            refused(
                r#"query { User(filter: {name: {_eq: "graph-near"}}, order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }"#,
            ),
        ],
    );
}

/// A child under an app read validator does not route through its vector index:
/// the validator sits above the scan, so routing would hide its check. A
/// graph-only selection there is refused like any other unrouted shape, while
/// the top level of the same collection still routes, and a child leaving
/// `includePending` at its default runs the exhaustive path.
///
/// Testo installs the validator with `NewNode { refuse_reads }`, which only
/// an in-process node takes, so the scenario runs under `ClientType::InProcess`
/// alone and every other client is filtered out before it starts.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.answered_by_the_index")]
fn a_graph_only_child_under_an_app_read_validator_is_refused() {
    let actions: Vec<Actions> = vec![
        NewNode {
            refuse_reads: Some("Book".to_owned()),
            ..Default::default()
        }
        .into(),
        collection(
            r#"type User {
                name: String
                books: [Book]
            }
            type Book {
                name: String
                author: User
                vector: [Float32!] @index(vector: {
                    dimensions: 2,
                    diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
                })
            }"#,
        ),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "reader" })),
            common: Common {
                capture: captures([("reader", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({
                "name": "graph-near",
                "vector": [0.9, 0.1],
                "_authorID": m::r("reader"),
            })),
            ..Default::default()
        }
        .into(),
        // The top level of the same collection routes and returns the reader's
        // page, which the validator leaves empty.
        Request {
            request: "query { Book(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }".into(),
            expected_data: json!({ "Book": [] }),
            ..Default::default()
        }
        .into(),
        // A child leaving the option at its default runs, the validator hiding
        // its books.
        Request {
            request: "query { User { name books(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0]}) } } }".into(),
            expected_data: json!({ "User": [{ "name": "reader", "books": [] }] }),
            ..Default::default()
        }
        .into(),
        // A graph-only child is refused.
        Request {
            request: "query { User { name books(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } } }".into(),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// Static explain plans with the runner's access settings and refuses a
/// graph-only child under an app read validator with the same message.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.answered_by_the_index")]
fn static_explain_of_a_graph_only_child_under_an_app_read_validator_is_refused() {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            refuse_reads: Some("Book".to_owned()),
            ..Default::default()
        }
        .into(),
        collection(
            r#"type User {
                name: String
                books: [Book]
            }
            type Book {
                name: String
                author: User
                vector: [Float32!] @index(vector: {
                    dimensions: 2,
                    diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}
                })
            }"#,
        ),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "reader" })),
            common: Common {
                capture: captures([("reader", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({
                "name": "graph-near",
                "vector": [0.9, 0.1],
                "_authorID": m::r("reader"),
            })),
            ..Default::default()
        }
        .into(),
    ];
    for mode in ["simple", "debug", "predict"] {
        actions.push(
            Request {
                request: format!(
                    "query @explain(type: {mode}) {{ User {{ name books(order: {{_alias: {{sim: DESC}}}}, limit: 1) {{ name sim: SIMILARITY(vector: {{vector: [1, 0], includePending: false}}) }} }} }}"
                )
                .into(),
                expected_error: Some(UNROUTED_ERROR.into()),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// Static explain refuses a graph-only cid query with the same message as
/// execution, rather than planning it through the field's own index.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.answered_by_the_index")]
fn static_explain_of_a_graph_only_cid_query_is_refused() {
    let mut actions = indexed_with_a_pending_write();
    actions.push(
        Request {
            request: Text::concat([
                Text::from(r#"query { User(docID: ""#),
                Text::reference("pendingNear"),
                Text::from(r#"") { _version { cid } } }"#),
            ]),
            common: Common {
                capture: captures([("pendingNearCID", "/data/User/0/_version/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    for mode in ["simple", "debug", "predict"] {
        actions.push(
            Request {
                request: Text::concat([
                    Text::from(format!(r#"query @explain(type: {mode}) {{ User(docID: ""#)),
                    Text::reference("pendingNear"),
                    Text::from(r#"", cid: ""#),
                    Text::reference("pendingNearCID"),
                    Text::from(
                        r#"", order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }"#,
                    ),
                ]),
                expected_error: Some(UNROUTED_ERROR.into()),
                ..Default::default()
            }
            .into(),
        );
    }
    run(integration_test::scenario_id!(), actions);
}

/// A direct `docID` query may route through the field's own vector index, but
/// it does not answer the graph-only shape the requirement permits.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.answered_by_the_index")]
fn a_graph_only_doc_id_query_on_a_vector_index_is_refused() {
    let mut actions = indexed_with_a_pending_write();
    actions.push(
        Request {
            request: Text::concat([
                Text::from(r#"query { User(docID: ""#),
                Text::reference("pendingNear"),
                Text::from(
                    r#"", order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }"#,
                ),
            ]),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

/// A `_version` selection is fetched alongside the documents rather than planned, so
/// the similarity beside it must still be refused rather than scored exactly.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.answered_by_the_index")]
fn a_graph_only_doc_id_query_asking_for_a_version_is_refused() {
    let mut actions = indexed_with_a_pending_write();
    actions.push(
        Request {
            request: Text::concat([
                Text::from(r#"query { User(docID: ""#),
                Text::reference("pendingNear"),
                Text::from(
                    r#"", order: {_alias: {sim: DESC}}, limit: 1) { name _version { cid } sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }"#,
                ),
            ]),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

/// An empty `cid` list returns no rows, so it must still be refused rather
/// than skipping the graph-only check.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.answered_by_the_index")]
fn a_graph_only_empty_cid_query_on_a_vector_index_is_refused() {
    let mut actions = indexed_with_a_pending_write();
    actions.push(
        Request {
            request: r#"query { User(cid: [], order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }"#.into(),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

/// An index that keeps no pending writes has nothing to skip, so the option
/// changes nothing, routed or not, the collection fallback included.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.skips_pending")]
fn a_graph_only_query_on_an_index_without_pending_writes_is_unchanged() {
    let both = json!([
        graph_near(),
        { "name": "far", "sim": m::similarity_score("COSINE", json!([0.0, 1.0]), json!([1, 0])) },
        { "name": "novec", "sim": Value::Null },
    ]);
    run(
        integration_test::scenario_id!(),
        vec![
            collection(
                "type User { name: String vector: [Float32!] @index(vector: {dimensions: 2, hnsw: {metric: COSINE}}) }",
            ),
            add("graph-near", json!([0.9, 0.1])),
            add("far", json!([0.0, 1.0])),
            // No vector, so only the collection fallback finds it.
            add("novec", Value::Null),
            nearest(", includePending: false", 5, both.clone()),
            Request {
                request: "query { User(order: {_alias: {sim: DESC}}) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }".into(),
                expected_data: json!({ "User": both }),
                ..Default::default()
            }
            .into(),
        ],
    );
}

/// The refusal follows the index the query's metric selects. Beside a DISKANN
/// index a synchronous one of another metric keeps nothing pending, so a
/// graph-only query naming that metric runs in any shape; one naming the
/// DISKANN index's metric, or none, is refused when the index does not answer.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.answered_by_the_index")]
fn a_graph_only_refusal_follows_the_index_of_the_querys_metric() {
    let unrouted = |selector: &str| -> String {
        format!(
            "query {{ User(order: {{_alias: {{sim: DESC}}}}) {{ name sim: SIMILARITY(vector: {{vector: [1, 0], includePending: false{selector}}}) }} }}"
        )
    };
    let refused = |selector: &str| -> Actions {
        Request {
            request: unrouted(selector).into(),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into()
    };
    run(
        integration_test::scenario_id!(),
        vec![
            collection(
                r#"type User {
                    name: String
                    vector: [Float32!]
                        @index(name: "by_cosine", vector: {dimensions: 2, diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}})
                        @index(name: "by_dot", vector: {dimensions: 2, hnsw: {metric: DOT}})
                }"#,
            ),
            add("half", json!([0.5, 0.5])),
            add("quarter", json!([0.25, 1.0])),
            Request {
                request: unrouted(", metric: DOT").into(),
                expected_data: json!({ "User": [
                    { "name": "half", "sim": 0.5 },
                    { "name": "quarter", "sim": 0.25 },
                ] }),
                ..Default::default()
            }
            .into(),
            refused(", metric: COSINE"),
            refused(""),
        ],
    );
}

/// `null` is the default, pending writes included: on a trained index it
/// returns the pending write an explicit `false` leaves out.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.include_pending")]
fn include_pending_takes_a_boolean() {
    let query = "query Q($flag: Boolean) { User(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: $flag}) } }";
    let mut actions = trained_with_a_pending_write();
    actions.extend([
            Request {
                request: r#"query { User(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: "no"}) } }"#.into(),
                expected_error: Some("_similarity 'includePending' must be a boolean".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: query.into(),
                variables: Some(json!({ "flag": "no" })),
                expected_error: Some("Variable \"$flag\"".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: query.into(),
                variables: Some(json!({ "flag": null })),
                expected_data: json!({ "User": [pending_near()] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: query.into(),
                variables: Some(json!({ "flag": false })),
                expected_data: json!({ "User": [graph_near()] }),
                ..Default::default()
            }
            .into(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// The open check refuses a graph-only subscription before the stream opens,
/// rather than dropping the option from every event's query.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.subscription")]
fn a_graph_only_subscription_on_a_vector_index_is_refused_before_opening() {
    run_over(
        integration_test::scenario_id!(),
        SUBSCRIPTION_CLIENTS,
        vec![
            collection(DISKANN_SDL),
            add("graph-near", json!([0.9, 0.1])),
            SubscriptionRequest {
                subscription: "stream".into(),
                request: Some(
                    "subscription { User(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } }"
                        .into(),
                ),
                expected_error: Some(UNROUTED_ERROR.into()),
                ..Default::default()
            }
            .into(),
        ],
    );
}

/// A `_join` names its target collection outright, so the open check has to
/// look through the join as well as through relations: a child under one is
/// refused too, not handed a stream that drops the option on every event.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.subscription")]
fn a_graph_only_subscription_under_a_join_is_refused_before_opening() {
    run_over(
        integration_test::scenario_id!(),
        SUBSCRIPTION_CLIENTS,
        vec![
            collection(USERS_AND_BOOKS_SDL),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "name": "graph-near", "vector": [0.9, 0.1] })),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "stream".into(),
                request: Some(
                    "subscription { User { name _join(collection: \"Book\", on: {name: \"name\"}) { sim: SIMILARITY(vector: {vector: [1, 0], includePending: false}) } } }"
                        .into(),
                ),
                expected_error: Some(UNROUTED_ERROR.into()),
                ..Default::default()
            }
            .into(),
        ],
    );
}

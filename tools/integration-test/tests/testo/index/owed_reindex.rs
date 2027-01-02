//! A migration's reindex that stops part way stays owed: the next open
//! settles it, and so do maintenance and the next schema change. Where open resumes
//! (after the last committed page) is pinned by
//! `db::index::reindex_resume`, since starting over builds the same index.
//!
//! The `increment` lens fails on the one document stored without `age`. It
//! is created last, so the rebuild commits its first pages before it reaches
//! that document, and purging it lets the rebuild through. Go's parity pin
//! has no document purge, so these run on the Rust clients only.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, NewNode, PatchCollection, PurgeDocs, Request, Restart,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::action::ActionInstance;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];
const SWEEP_OUTSIDE_SCENARIO_MS: u64 = 3_600_000;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// Only the receiving node migrates. Settlement must follow the merge's
/// own wake, not a periodic sweep or another schema change.
fn off_version_merge(
    sdl: &str,
    lens: LensModule,
    docs: Vec<Value>,
) -> Vec<ActionInstance<integration_test::actions::Actions>> {
    let mut actions = Vec::new();
    for node in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                deferred_index_sweep_ms: Some(SWEEP_OUTSIDE_SCENARIO_MS),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: sdl.into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        PatchCollection {
            patch:
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"level","Kind":"Int"}}]"#
                    .into(),
            lens: Some(Lens {
                lenses: Some(vec![lens]),
            }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            docs: Some(docs),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("defra.collection_version.merge_reindex_settlement")]
fn off_version_merge_rebuilds_a_fulltext_only_index() {
    let mut actions = off_version_merge(
        "type Users { name: String note: String @fulltext }",
        LensModule {
            arguments: json!({ "src": "name", "dst": "note" }),
            path: "bin/lenses/copy.wasm".into(),
        },
        vec![json!({ "name": "orchard", "note": "cobalt" })],
    );
    actions.push(
        Request {
            request: r#"query { Users {
                note
                current: BM25(query: "orchard", fields: ["note"])
                old: BM25(query: "cobalt", fields: ["note"])
            } }"#
                .into(),
            expected_data: json!({ "Users": [
                { "note": "orchard", "current": m::positive(), "old": 0.0 }
            ] }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    ..Default::default()
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(RUST_CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.merge_reindex_settlement")]
fn off_version_merge_settles_indexes() {
    let replicated_names: Vec<Value> = (0..64)
        .map(|user| json!({ "name": format!("lagging-{user}") }))
        .collect();
    let mut actions = off_version_merge(
        "type Users { name: String age: Int @index }",
        LensModule {
            arguments: json!({ "field": "age", "value": 5 }),
            path: "bin/lenses/increment.wasm".into(),
        },
        (0..64)
            .map(|user| json!({ "name": format!("lagging-{user}"), "age": user + 20 }))
            .collect(),
    );
    actions.extend([
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": m::unordered(json!(replicated_names)) }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    ..Default::default()
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: FILTER_BY_AGE.into(),
            expected_data: json!({ "Users": [{ "name": "lagging-0", "age": 25 }] }),
            common: Common {
                eventually: Some(Eventually::default()),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: EXPLAIN_FILTER_BY_AGE.into(),
            expected_data: m::explain_scan(json!({ "indexFetches": 1 })),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(10_000),
                    ..Default::default()
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(RUST_CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// More documents than one rebuild page holds.
const USERS: usize = 300;

#[test]
#[mantra_macros::req_test("defra.collection_version.merge_reindex_settlement")]
#[mantra_macros::req_test("defra.index.owed_reindex.resume")]
fn maintenance_retries_a_failed_rebuild_without_another_schema_change() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: [
            stopped_rebuild(None),
            vec![Request {
                request: EXPLAIN_FILTER_BY_AGE.into(),
                expected_data: m::explain_scan(json!({ "indexFetches": 1 })),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(30_000),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into()],
            settled(),
        ]
        .concat(),
        ..Default::default()
    }
    .execute();
}

const FILTER_BY_AGE: &str = "query { Users(filter: {age: {_eq: 25}}) { name age } }";

const EXPLAIN_FILTER_BY_AGE: &str =
    "query @explain(type: execute) { Users(filter: {age: {_eq: 25}}) { name } }";

const FILTER_FROM_FIVE: &str = "query { Users(filter: {age: {_ge: 5}}) { age } }";

const EXPLAIN_FILTER_FROM_FIVE: &str =
    "query @explain(type: execute) { Users(filter: {age: {_ge: 5}}) { age } }";

fn users() -> Vec<Value> {
    (0..USERS)
        .map(|user| json!({ "name": format!("u{user:03}"), "age": user }))
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.bm25.owed_reindex")]
fn bm25_waits_for_the_rebuild_of_a_fulltext_only_collection() {
    let search = r#"query { Users(filter: {name: {_eq: "Ada"}}) {
        score: BM25(query: "Ada", fields: ["name"])
    } }"#;
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: [
            stopped_rebuild_with(
                Some(SWEEP_OUTSIDE_SCENARIO_MS),
                "type Users { name: String @fulltext title: String age: Int }",
                vec![json!({ "name": "Ada", "title": "Ada", "age": 20 })],
            ),
            vec![
                Request {
                    request: search.into(),
                    expected_error: Some(
                        "fulltext index for field 'name' is not ready on collection 'Users'".into(),
                    ),
                    ..Default::default()
                }
                .into(),
                Request {
                    request: r#"query { Users { score: BM25(query: "Ada", fields: ["title"]) } }"#
                        .into(),
                    expected_data: json!({ "Users": [{ "score": 0.0 }] }),
                    ..Default::default()
                }
                .into(),
                Restart::default().into(),
                Request {
                    request: search.into(),
                    expected_data: json!({ "Users": [{ "score": m::positive() }] }),
                    ..Default::default()
                }
                .into(),
            ],
        ]
        .concat(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.owed_reindex.vector_metric")]
fn a_rebuild_keeps_the_vector_metric_without_searching_the_index() {
    let page = "{ Users(order: {_alias: {score: DESC}}, limit: 2) {
        name score: SIMILARITY(embedding: {vector: [1, 0]})
    } }";
    let ranked = || Request {
        request: page.into(),
        expected_data: json!({"Users": [
            {"name": "A", "score": 2.0}, {"name": "B", "score": 1.0}
        ]}),
        common: Common {
            compare: Some(true),
            ..Default::default()
        },
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: [
            stopped_rebuild_with(
                Some(SWEEP_OUTSIDE_SCENARIO_MS),
                "type Users {
                    name: String age: Int plain: [Float32!]
                    embedding: [Float32!] @index(vector: {dimensions: 2, flat: {metric: DOT}})
                }",
                vec![
                    json!({"name": "A", "age": 20, "embedding": [2, 2], "plain": [2, 2]}),
                    json!({"name": "B", "age": 25, "embedding": [1, 0], "plain": [1, 0]}),
                ],
            ),
            vec![
                Request {
                    request: format!("query @explain(type: execute) {page}").into(),
                    expected_data: m::explain_scan(json!({"indexFetches": 0})),
                    ..Default::default()
                }
                .into(),
                ranked().into(),
                Request {
                    request: "{
                        named: Users(order: {_alias: {score: DESC}}, limit: 1) {
                            name score: SIMILARITY(embedding: {vector: [1, 0], metric: COSINE})
                        }
                        plain: Users(order: {_alias: {score: DESC}}, limit: 1) {
                            name score: SIMILARITY(plain: {vector: [1, 0]})
                        }
                    }"
                    .into(),
                    expected_data: json!({
                        "named": [{"name": "B", "score": 1.0}],
                        "plain": [{"name": "B", "score": 1.0}]
                    }),
                    ..Default::default()
                }
                .into(),
                Restart::default().into(),
                ranked().into(),
                Request {
                    request: format!("query @explain(type: execute) {page}").into(),
                    expected_data: m::explain_scan(json!({"indexFetches": m::positive()})),
                    ..Default::default()
                }
                .into(),
            ],
        ]
        .concat(),
        ..Default::default()
    }
    .execute();
}

/// A collection indexed on `age`, its users, the last one without an `age`,
/// and a migration whose lens adds 5 to `age`, which the rebuild fails on at
/// that last user, who is then purged.
fn stopped_rebuild(
    sweep_ms: Option<u64>,
) -> Vec<ActionInstance<integration_test::actions::Actions>> {
    stopped_rebuild_with(
        sweep_ms,
        "type Users { name: String age: Int @index }",
        users(),
    )
}

fn stopped_rebuild_with(
    sweep_ms: Option<u64>,
    sdl: &str,
    docs: Vec<Value>,
) -> Vec<ActionInstance<integration_test::actions::Actions>> {
    vec![
        NewNode {
            database_dir: Some("".into()),
            deferred_index_sweep_ms: sweep_ms,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: sdl.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            docs: Some(docs),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "ageless" })),
            common: Common {
                capture: captures([("ageless", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch:
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"level","Kind":"Int"}}]"#
                    .into(),
            lens: Some(Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "field": "age", "value": 5 }),
                    path: "bin/lenses/increment.wasm".into(),
                }]),
            }),
            ..Default::default()
        }
        .into(),
        PurgeDocs {
            collection: "Users".into(),
            doc_ids: vec![Text::reference("ageless")],
            expected_count: Some(1),
            ..Default::default()
        }
        .into(),
    ]
}

/// Once the reindex settles, the index answers the filter with the migrated
/// value of every document. The range is read from the index, so a document
/// the rebuild skipped is missing from it rather than found by a scan.
fn settled() -> Vec<ActionInstance<integration_test::actions::Actions>> {
    vec![
        Request {
            request: EXPLAIN_FILTER_BY_AGE.into(),
            expected_data: m::explain_scan(json!({ "indexFetches": 1 })),
            ..Default::default()
        }
        .into(),
        Request {
            request: FILTER_BY_AGE.into(),
            expected_data: json!({ "Users": [{ "name": "u020", "age": 25 }] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: EXPLAIN_FILTER_FROM_FIVE.into(),
            expected_data: m::explain_scan(json!({ "indexFetches": USERS })),
            ..Default::default()
        }
        .into(),
        Request {
            request: FILTER_FROM_FIVE.into(),
            expected_data: json!({
                "Users": m::unordered(json!(
                    (0..USERS).map(|user| json!({ "age": user + 5 })).collect::<Vec<_>>()
                )),
            }),
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.index.owed_reindex.resume")]
fn a_stopped_rebuild_stays_owed_and_the_next_open_settles_it() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: [
            stopped_rebuild(Some(SWEEP_OUTSIDE_SCENARIO_MS)),
            vec![
                Request {
                    request: EXPLAIN_FILTER_BY_AGE.into(),
                    expected_data: m::explain_scan(json!({ "indexFetches": 0 })),
                    ..Default::default()
                }
                .into(),
                Request {
                    request: FILTER_BY_AGE.into(),
                    expected_data: json!({ "Users": [{ "name": "u020", "age": 25 }] }),
                    ..Default::default()
                }
                .into(),
                Restart::default().into(),
            ],
            settled(),
        ]
        .concat(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.owed_reindex.resume")]
fn a_stopped_rebuild_stays_owed_and_the_next_schema_change_settles_it() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: [
            stopped_rebuild(Some(SWEEP_OUTSIDE_SCENARIO_MS)),
            vec![PatchCollection {
                patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"rank","Kind":"Int"}}]"#
                    .into(),
                ..Default::default()
            }
            .into()],
            settled(),
        ]
        .concat(),
        ..Default::default()
    }
    .execute();
}

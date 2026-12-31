//! A node compiles the queries it runs, keeps them on disk within a size
//! limit, and answers every query as it does without them.

use std::sync::Arc;
use std::time::Duration;

use defra_node::{CompiledQueryGate, CompiledQueryGateWait, QueryGateStop};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, Close, CompiledQueryFiles, CompiledQueryReport, ConnectPeers,
    ExpectHeldCompiledQueryRan, NewNode, PatchCollection, Purge, Request, Restart,
    WaitCompiledQueryHeld,
};
use integration_test::scenario::{captures, Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use regolith::sync::{Event, EventWait};
use serde_json::{json, Value};

const MIN_CACHE_BYTES: u64 = 16 * 1024 * 1024;

const SDL: &str = r#"
    type Author { name: String, books: [Book] }
    type Book { title: String, year: Int, genre: String, author: Author }
    type Shelf { name: String }
    type Tag { name: String, grp: String, rank: Int @index, level: Float32 }
"#;

const READINGS_SDL: &str = "type Reading { name: String, a: Int, b: Int, c: Int, d: Int, e: Int }";

const BOOKS: [(&str, i64, &str, Option<usize>); 5] = [
    ("Dune", 1965, "scifi", Some(0)),
    ("Emma", 1815, "classic", Some(1)),
    ("Neuromancer", 1984, "scifi", None),
    ("Persuasion", 1817, "classic", Some(1)),
    ("Ubik", 1969, "scifi", None),
];

const TAGS: [(&str, &str, i64, f64); 4] = [
    ("abc", "g", 10, 16_777_216.0),
    ("a_c", "g", 20, 1.0),
    ("a%c", "h", 30, 0.1),
    ("xyz", "h", 40, 0.2),
];

const AUTHORS: [&str; 2] = ["Herbert", "Austen"];

fn on(node: &str) -> Common {
    Common {
        node: Some(node.to_owned()),
        ..Default::default()
    }
}

fn documents(node: &str) -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![AddCollection {
        sdl: SDL.into(),
        common: on(node),
        ..Default::default()
    }
    .into()];
    for (index, name) in AUTHORS.iter().enumerate() {
        actions.push(
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": name })),
                common: Common {
                    capture: captures([(format!("{node}{index}").as_str(), "/docID")]),
                    ..on(node)
                },
                ..Default::default()
            }
            .into(),
        );
    }
    for (title, year, genre, author) in BOOKS {
        let mut doc = json!({ "title": title, "year": year, "genre": genre });
        if let Some(author) = author {
            doc["_authorID"] = m::r(&format!("{node}{author}"));
        }
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(doc),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for (name, grp, rank, level) in TAGS {
        actions.push(
            AddDoc {
                collection: "Tag".into(),
                doc_map: Some(json!({ "name": name, "grp": grp, "rank": rank, "level": level })),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

/// The collection the compiling shape reads, with five documents.
fn readings(node: &str) -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![AddCollection {
        sdl: READINGS_SDL.into(),
        common: on(node),
        ..Default::default()
    }
    .into()];
    for index in 0..5 {
        let value = index + 1;
        actions.push(
            AddDoc {
                collection: "Reading".into(),
                doc_map: Some(json!({
                    "name": format!("r{index}"),
                    "a": value, "b": value, "c": value, "d": value, "e": value,
                })),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

fn queries() -> Vec<(&'static str, Value, Vec<String>)> {
    vec![
        (
            "query { Book(filter: {year: {_gt: 1900}}, order: {title: ASC}) { title year } }",
            json!({ "Book": [
                { "title": "Dune", "year": 1965 },
                { "title": "Neuromancer", "year": 1984 },
                { "title": "Ubik", "year": 1969 },
            ] }),
            vec![],
        ),
        (
            "query { Book(order: {year: DESC}, limit: 2) { title } }",
            json!({ "Book": [{ "title": "Neuromancer" }, { "title": "Ubik" }] }),
            vec![],
        ),
        (
            "query { Book(order: {title: ASC}, limit: 2, offset: 1) { title } }",
            json!({ "Book": [{ "title": "Emma" }, { "title": "Neuromancer" }] }),
            vec![],
        ),
        ("query { COUNT(Book: {}) }", json!({ "COUNT": 5 }), vec![]),
        (
            "query { Book(groupBy: [genre]) { genre GROUP { title } } }",
            json!({ "Book": [
                { "genre": "classic", "GROUP": [{ "title": "Emma" }, { "title": "Persuasion" }] },
                { "genre": "scifi", "GROUP": [
                    { "title": "Dune" }, { "title": "Neuromancer" }, { "title": "Ubik" },
                ] },
            ] }),
            vec![
                "/data/Book".to_owned(),
                "/data/Book/0/GROUP".to_owned(),
                "/data/Book/1/GROUP".to_owned(),
            ],
        ),
        ("query { Shelf { name } }", json!({ "Shelf": [] }), vec![]),
        (
            "query { Author(order: {name: ASC}) { name books(order: {title: ASC}) { title } } }",
            json!({ "Author": [
                { "name": "Austen", "books": [{ "title": "Emma" }, { "title": "Persuasion" }] },
                { "name": "Herbert", "books": [{ "title": "Dune" }] },
            ] }),
            vec![],
        ),
        (
            r#"query { Tag(filter: {name: {_like: "a_c"}}, order: {name: ASC}) { name } }"#,
            json!({ "Tag": [{ "name": "a_c" }] }),
            vec![],
        ),
        (
            r#"query { Tag(filter: {name: {_nilike: "A_C"}}, order: {name: ASC}) { name } }"#,
            json!({ "Tag": [{ "name": "a%c" }, { "name": "abc" }, { "name": "xyz" }] }),
            vec![],
        ),
        (
            "query { Tag(filter: {_or: [{rank: {_eq: 30}}, {rank: {_eq: 10}}]}) { rank } }",
            json!({ "Tag": [{ "rank": 30 }, { "rank": 10 }] }),
            vec![],
        ),
        (
            "query { Tag(filter: {_or: [{rank: {_eq: 30}}, {rank: {_eq: 10}}]}, limit: 1) { rank } }",
            json!({ "Tag": [{ "rank": 30 }] }),
            vec![],
        ),
        (
            "query { Tag(groupBy: [grp]) { grp total: SUM(GROUP: {field: level}) } }",
            json!({ "Tag": [
                { "grp": "g", "total": 16_777_217.0 },
                { "grp": "h", "total": 0.30000000000000004 },
            ] }),
            vec!["/data/Tag".to_owned()],
        ),
        (
            r#"query { AVG(Tag: {field: level, filter: {grp: {_eq: "h"}}}) }"#,
            json!({ "AVG": 0.15000000000000002 }),
            vec![],
        ),
        (
            r#"query { SUM(Tag: {field: level, filter: {grp: {_eq: "g"}}}) }"#,
            json!({ "SUM": 16_777_217.0 }),
            vec![],
        ),
    ]
}

fn requests(node: &str) -> Vec<Actions> {
    queries()
        .into_iter()
        .map(|(request, expected, unordered)| {
            Request {
                request: request.into(),
                expected_data: expected,
                common: Common {
                    unordered,
                    ..on(node)
                },
                ..Default::default()
            }
            .into()
        })
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries")]
fn a_query_answers_the_same_with_compiled_queries_off() {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            common: on("on"),
            ..Default::default()
        }
        .into(),
        NewNode {
            compiled_queries: Some(false),
            common: on("off"),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(documents("on"));
    actions.extend(documents("off"));
    actions.extend(requests("on"));
    actions.extend(requests("off"));
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

const SHAPE: &str =
    "query { Book(filter: {year: {_gt: 1900}}, order: {title: ASC}) { title year } }";

fn shape_answer() -> Value {
    json!({ "Book": [
        { "title": "Dune", "year": 1965 },
        { "title": "Neuromancer", "year": 1984 },
        { "title": "Ubik", "year": 1969 },
    ] })
}

fn shape_request() -> Actions {
    Request {
        request: SHAPE.into(),
        expected_data: shape_answer(),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries")]
fn a_node_reports_the_queries_it_compiled() {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            common: on("db"),
            ..Default::default()
        }
        .into(),
        NewNode {
            compiled_queries: Some(false),
            common: on("off"),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(documents("db"));
    actions.extend([shape_request(), shape_request(), shape_request()]);
    actions.push(report(
        "db",
        json!({ "enabled": true, "answered": 3, "prepared": 1 }),
    ));
    actions.push(
        CompiledQueryReport {
            expected_data: json!({ "enabled": false }),
            common: on("off"),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

fn repeated(expected: u64) -> Actions {
    CompiledQueryReport {
        expected_data: m::object(json!({ "enabled": true, "repeated": expected })),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.repeated")]
fn a_repeated_query_gives_the_same_answer_and_is_counted() {
    let mut actions: Vec<Actions> = vec![NewNode {
        common: on("db"),
        ..Default::default()
    }
    .into()];
    actions.extend(documents("db"));
    actions.extend([
        shape_request(),
        repeated(0),
        shape_request(),
        shape_request(),
        CompiledQueryReport {
            expected_data: m::object(json!({
                "enabled": true,
                "answered": 3,
                "repeated": m::at_least(2),
            })),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.repeated")]
fn a_repeated_query_follows_a_schema_change() {
    let mut actions: Vec<Actions> = vec![NewNode {
        common: on("db"),
        ..Default::default()
    }
    .into()];
    actions.extend(documents("db"));
    actions.extend([
        shape_request(),
        shape_request(),
        repeated(1),
        PatchCollection {
            patch: r#"[{ "op": "add", "path": "/Book/Fields/-", "value": {"Name": "pages", "Kind": "Int"} }]"#.into(),
            ..Default::default()
        }
        .into(),
        shape_request(),
        repeated(1),
        shape_request(),
        repeated(2),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

/// Five integer comparisons: a shape every node compiles to machine code after its first run.
const COMPILING: &str = "query { Reading(filter: {_and: [{a: {_gt: 0}}, {b: {_gt: 0}}, {c: {_gt: 0}}, {d: {_gt: 0}}, {e: {_gt: 0}}]}, order: {name: ASC}) { name a } }";

fn compiling_request(node: &str) -> Actions {
    Request {
        request: COMPILING.into(),
        expected_data: json!({ "Reading": [
            { "name": "r0", "a": 1 }, { "name": "r1", "a": 2 }, { "name": "r2", "a": 3 },
            { "name": "r3", "a": 4 }, { "name": "r4", "a": 5 },
        ] }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn soon() -> Option<Eventually> {
    Some(Eventually {
        timeout_millis: Some(60_000),
        ..Default::default()
    })
}

fn report(node: &str, expected: Value) -> Actions {
    CompiledQueryReport {
        expected_data: m::object(expected),
        common: Common {
            eventually: soon(),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

/// The node ran the compiling shape and its machine code is on disk.
fn compiled_to_disk(node: &str) -> Vec<Actions> {
    vec![
        compiling_request(node),
        compiling_request(node),
        report(node, json!({ "compiled": m::at_least(1) })),
        CompiledQueryFiles {
            expected_data: m::object(json!({ "files": m::at_least(1) })),
            common: Common {
                eventually: soon(),
                ..on(node)
            },
            ..Default::default()
        }
        .into(),
    ]
}

fn on_disk() -> NewNode {
    NewNode {
        database_dir: Some(String::new()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache")]
fn the_compiled_query_directory_stays_within_its_limit() {
    let mut actions: Vec<Actions> = vec![NewNode {
        compiled_query_cache_bytes: Some(MIN_CACHE_BYTES),
        ..on_disk()
    }
    .into()];
    actions.extend(documents("db"));
    actions.extend(requests("db"));
    actions.extend(readings("db"));
    actions.extend(compiled_to_disk("db"));
    actions.push(
        CompiledQueryFiles {
            limit_bytes: Some(MIN_CACHE_BYTES),
            expected_data: m::object(
                json!({ "onDisk": true, "files": m::at_least(1), "withinLimit": true }),
            ),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache")]
fn a_node_in_memory_writes_no_compiled_query_file() {
    let mut actions: Vec<Actions> = vec![NewNode::default().into()];
    actions.extend(documents("db"));
    actions.extend(requests("db"));
    actions.push(
        CompiledQueryFiles {
            expected_data: json!({ "onDisk": false, "files": 0, "bytes": 0 }),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache")]
fn a_compiled_query_limit_under_the_minimum_fails_startup() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![NewNode {
            compiled_query_cache_bytes: Some(MIN_CACHE_BYTES - 1),
            expected_error: Some(
                "compiled query cache size must be at least 16777216 bytes; turn compiled \
                 queries off instead"
                    .into(),
            ),
            ..on_disk()
        }
        .into()],
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache")]
fn a_purge_removes_the_compiled_query_files() {
    let mut node = on_disk();
    node.development = Some(true);
    let mut actions: Vec<Actions> = vec![node.into()];
    actions.extend(readings("db"));
    actions.extend(compiled_to_disk("db"));
    actions.push(Purge::default().into());
    actions.push(
        CompiledQueryFiles {
            expected_data: m::object(json!({ "files": 0 })),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache")]
fn a_node_on_disk_keeps_its_compiled_queries_across_a_restart() {
    let mut actions: Vec<Actions> = vec![on_disk().into()];
    actions.extend(documents("db"));
    actions.extend(readings("db"));
    actions.extend(compiled_to_disk("db"));
    actions.push(Restart::default().into());
    actions.push(compiling_request("db"));
    actions.push(report(
        "db",
        json!({ "loaded": m::at_least(1), "prepared": 0 }),
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

/// A node whose job task holds a round on a blocking thread closes, the round runs because the
/// stop waited for it, and the node opens again at once on the same store and answers. Holding the
/// round makes this deterministic: the round is certain to be in flight when the node closes, so a
/// stop that does not wait for it fails here every time (#4109).
#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.cache.reopen")]
fn a_node_reopened_on_its_store_at_once_finds_its_compiled_queries_free() {
    let mut actions: Vec<Actions> = vec![NewNode {
        database_dir: Some(String::new()),
        compiled_query_gate: true,
        ..Default::default()
    }
    .into()];
    actions.extend(readings("db"));
    // Building the node wakes the job task, so its first round parks at the gate before this
    // request. The gate holds whichever round reaches it first, and the store's lock with it.
    actions.push(compiling_request("db"));
    actions.push(WaitCompiledQueryHeld::default().into());
    actions.push(
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
    );
    // The stop waited for the round, so it ran and let go.
    actions.push(ExpectHeldCompiledQueryRan::default().into());
    actions.push(Restart::default().into());
    // The store reopens at once: it fails here if the round still held the lock.
    actions.push(compiling_request("db"));
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

fn peer(name: &str, sharing: Option<bool>) -> Actions {
    NewNode {
        network: true,
        compiled_query_sharing: sharing,
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn connect(from: &str, to: &str) -> Actions {
    ConnectPeers {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.sharing")]
fn a_peer_compiles_a_query_shape_another_node_ran() {
    let mut actions: Vec<Actions> = vec![peer("a", None), peer("b", None), connect("a", "b")];
    actions.extend(readings("a"));
    actions.extend(readings("b"));
    actions.extend([
        compiling_request("a"),
        compiling_request("a"),
        report(
            "a",
            json!({ "compiled": m::at_least(1), "shared": m::at_least(1) }),
        ),
        report(
            "b",
            json!({ "received": m::at_least(1), "compiled": m::at_least(1), "prepared": 1 }),
        ),
        compiling_request("b"),
        report("b", json!({ "prepared": 1, "answered": m::at_least(1) })),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

/// A node releases its compiled-queries directory before `shutdown` returns, so a node built
/// over the same store directory in the same process opens at once (#4109).
#[test]
#[mantra_macros::req_test("defra.node.close.releases_compiled_query_cache")]
fn a_closed_node_leaves_its_compiled_query_directory_free() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store");
        for cycle in 0..2 {
            let node = integration_test::node_builder()
                .data_path(&path)
                .build()
                .await
                .unwrap_or_else(|error| panic!("cycle {cycle}: open failed: {error}"));
            node.add_collection_if_missing("type User { name: String }")
                .await
                .unwrap();
            let response = node.execute("query { User { name } }").await;
            assert!(!response.has_errors(), "cycle {cycle}: {:?}", response.errors);
            node.shutdown().await.unwrap();
            let free = query::sagax_bridge::SagaxRuntime::new(query::sagax_bridge::SagaxConfig {
                cache_dir: Some(db::compiled_queries::cache_dir_in(&path)),
                ..Default::default()
            })
            .is_ok();
            assert!(
                free,
                "cycle {cycle}: the compiled-queries directory was still locked when shutdown returned"
            );
            drop(node);
        }
    })
    .unwrap();
}

/// Holds the first compiled query a job writes, and the cache's files with it, until the database
/// begins to close.
#[derive(Default)]
struct HeldWrite {
    held: Event,
    /// Set when the close, not the gate's own deadline, ended the wait.
    let_go: Event,
}

impl CompiledQueryGate for HeldWrite {
    fn enter<'gate>(&'gate self, _: Option<QueryGateStop<'gate>>) -> CompiledQueryGateWait<'gate> {
        Box::pin(std::future::ready(()))
    }

    fn writing<'gate>(&'gate self, closing: EventWait<'gate>) -> CompiledQueryGateWait<'gate> {
        Box::pin(async move {
            if !self.held.is_set() {
                self.held.set();
                closing.await;
                self.let_go.set();
            }
        })
    }
}

/// A job that outlasts the shutdown's one-second wait for it, but ends while the worker pool stops,
/// does not fail the shutdown (#5441).
#[test]
#[mantra_macros::req_test("defra.node.close.releases_compiled_query_cache")]
fn a_slow_compile_does_not_fail_a_shutdown() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("store");
        let gate = Arc::new(HeldWrite::default());
        let node = integration_test::node_builder()
            .data_path(&path)
            .with_compiled_query_gate(gate.clone())
            .build()
            .await
            .unwrap();
        node.add_collection_if_missing(READINGS_SDL).await.unwrap();
        let add = r#"mutation { add_Reading(input: {name: "r0", a: 1, b: 1, c: 1, d: 1, e: 1}) { name } }"#;
        for request in [add, COMPILING, COMPILING] {
            let response = node.execute(request).await;
            assert!(!response.has_errors(), "{:?}", response.errors);
        }
        workers::timeout(Duration::from_secs(30), gate.held.wait())
            .await
            .expect("no job wrote a compiled query");
        node.shutdown().await.unwrap();
        assert!(gate.let_go.is_set(), "the write was not held until the close");
        query::sagax_bridge::SagaxRuntime::new(query::sagax_bridge::SagaxConfig {
            cache_dir: Some(db::compiled_queries::cache_dir_in(&path)),
            ..Default::default()
        })
        .expect("the compiled-queries directory was still locked when shutdown returned");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.sharing")]
fn a_node_with_sharing_off_tells_its_peers_nothing() {
    let mut actions: Vec<Actions> =
        vec![peer("a", Some(false)), peer("b", None), connect("a", "b")];
    actions.extend(readings("a"));
    actions.extend(documents("b"));
    actions.extend([
        compiling_request("a"),
        compiling_request("a"),
        report("a", json!({ "compiled": m::at_least(1) })),
        Request {
            request: "query { Shelf { name } }".into(),
            expected_data: json!({ "Shelf": [] }),
            common: on("b"),
            ..Default::default()
        }
        .into(),
        report("a", json!({ "shared": 0, "unsent": 0 })),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.compiled_queries.dates")]
fn a_query_that_returns_a_date_is_compiled_and_one_that_compares_it_is_not() {
    let request = |request: &str, expected: Value| -> Actions {
        Request {
            request: request.into(),
            expected_data: expected,
            ..Default::default()
        }
        .into()
    };
    let answered = |count: u64| -> Actions {
        CompiledQueryReport {
            expected_data: m::object(json!({ "enabled": true, "answered": count })),
            ..Default::default()
        }
        .into()
    };
    let mut actions: Vec<Actions> = vec![AddCollection {
        sdl: "type Event { name: String, at: DateTime }".into(),
        ..Default::default()
    }
    .into()];
    for (name, at) in [
        ("offset", json!("2026-01-01T00:30:00+01:00")),
        ("whole", json!("2026-01-01T00:00:00Z")),
        ("fraction", json!("2026-01-01T00:00:00.5Z")),
        ("unset", Value::Null),
    ] {
        actions.push(
            AddDoc {
                collection: "Event".into(),
                doc_map: Some(json!({ "name": name, "at": at })),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        request(
            "query { Event(order: {name: ASC}) { name at } }",
            json!({ "Event": [
                { "name": "fraction", "at": "2026-01-01T00:00:00.5Z" },
                { "name": "offset", "at": "2026-01-01T00:30:00+01:00" },
                { "name": "unset", "at": null },
                { "name": "whole", "at": "2026-01-01T00:00:00Z" },
            ] }),
        ),
        answered(1),
        request(
            r#"query { Event(filter: {at: {_lt: "2026-01-01T00:00:00Z"}}) { name at } }"#,
            json!({ "Event": [{ "name": "offset", "at": "2026-01-01T00:30:00+01:00" }] }),
        ),
        request(
            "query { Event(order: {at: ASC}, limit: 1) { name } }",
            json!({ "Event": [{ "name": "unset" }] }),
        ),
        answered(1),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

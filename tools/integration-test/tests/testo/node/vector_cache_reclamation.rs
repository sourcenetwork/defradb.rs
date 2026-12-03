//! With the node's vector memory budget full, a searched DiskANN index takes
//! the codes of one that has gone idle, and dropping an index leaves its room
//! to the others. Either way every search returns what it returned before.

use integration_test::actions::{Actions, AddCollection, DeleteIndex, NewNode, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::prelude::ActionInstance;

type Action = ActionInstance<Actions>;

const DOCUMENTS: usize = 1_024;
/// Room for one compact code table and the hot search's working set once
/// the older table is gone, with little to spare while it is loaded.
const BUDGET: u64 = 36_900;

fn node() -> Action {
    NewNode {
        vector_memory_budget: Some(BUDGET),
        ..Default::default()
    }
    .into()
}

fn create(name: &str) -> Action {
    AddCollection {
        sdl: format!(
            "type {name} {{
                title: String
                embedding: [Float32!] @index(vector: {{
                    dimensions: 4,
                    diskann: {{metric: COSINE, R: 8, m: 2, lSearch: 24, residentCodes: true}}
                }})
            }}"
        )
        .into(),
        ..Default::default()
    }
    .into()
}

fn populate(name: &str) -> Action {
    let documents = (0..DOCUMENTS)
        .map(|i| format!("{{title: \"n{i}\", embedding: [{i}, 1, 0, 0]}}"))
        .collect::<Vec<_>>()
        .join(", ");
    Request {
        request: format!("mutation {{ add_{name}(input: [{documents}]) {{ title }} }}").into(),
        expected_data: json!({
            format!("add_{name}"): (0..DOCUMENTS)
                .map(|i| json!({ "title": format!("n{i}") }))
                .collect::<Vec<_>>()
        }),
        ..Default::default()
    }
    .into()
}

fn search(name: &str, explain: bool) -> String {
    format!(
        "query {} {{ {name}(limit: 5, order: {{_alias: {{sim: DESC}}}}) {{
            title sim: SIMILARITY(embedding: {{vector: [0, 1, 0, 0]}})
        }} }}",
        if explain {
            "@explain(type: execute)"
        } else {
            ""
        }
    )
}

/// The five nearest documents, with their scores.
fn hits(name: &str) -> Action {
    Request {
        request: search(name, false).into(),
        expected_data: json!({
            name: (0..5)
                .map(|i| json!({
                    "title": format!("n{i}"),
                    "sim": m::similarity_score("COSINE", json!([i, 1, 0, 0]), json!([0, 1, 0, 0])),
                }))
                .collect::<Vec<_>>()
        }),
        ..Default::default()
    }
    .into()
}

/// What a search of `Hot` fetches while its codes are read from storage.
fn high_reads() -> Value {
    m::explain_scan(json!({ "indexFetches": m::at_least(100), "docFetches": 5 }))
}

/// What it fetches once it keeps its working set in memory.
fn low_reads() -> Value {
    m::all(json!([
        m::explain_scan(json!({ "docFetches": 5 })),
        m::not(high_reads()),
    ]))
}

fn reads(expected_data: Value) -> Action {
    Request {
        request: search("Hot", true).into(),
        expected_data,
        ..Default::default()
    }
    .into()
}

fn drop_index(name: &str) -> Action {
    DeleteIndex {
        collection: name.into(),
        index_name: format!("{name}_embedding_ASC"),
        ..Default::default()
    }
    .into()
}

/// The older index, loaded and searched once.
fn cold_then_hot() -> Vec<Action> {
    vec![
        node(),
        create("Cold"),
        populate("Cold"),
        hits("Cold"),
        create("Hot"),
        populate("Hot"),
        hits("Hot"),
        reads(high_reads()),
    ]
}

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("defra.node.vector_cache_reclamation")]
fn a_hot_index_reclaims_room_from_an_older_cold_index() {
    let mut actions = cold_then_hot();
    actions.extend((0..20).map(|_| hits("Hot")));
    actions.extend([reads(low_reads()), hits("Cold"), hits("Hot")]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// Too few searches of `Hot` for `Cold` to count as idle: the room comes from
/// the drop.
#[test]
#[mantra_macros::req_test("defra.node.vector_cache_reclamation")]
fn dropping_an_index_leaves_its_room_to_the_searched_one() {
    let mut actions = cold_then_hot();
    actions.extend([
        drop_index("Cold"),
        hits("Hot"),
        hits("Hot"),
        reads(low_reads()),
        hits("Cold"),
        hits("Hot"),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

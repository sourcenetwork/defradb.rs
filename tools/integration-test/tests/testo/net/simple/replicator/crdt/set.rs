//! Two peers update one set field while apart, then replicate to each other:
//! both end at the same set. Each node creates the same document, which
//! content addressing gives the same ID and first block, so the updates
//! diverge from one shared history. Set CRDTs are defradb.rs only, so the
//! tests run only against the Rust node.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddReplicator, NewNode, Request, WaitForPeersEvents,
};
use integration_test::scenario::{captures, Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const NODES: [&str; 2] = ["db0", "db1"];

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// Both nodes hold `{name: "one", tags: ["a"]}` and see each other.
fn shared_document() -> Vec<Actions> {
    let mut actions: Vec<Actions> = Vec::new();
    for node in NODES {
        actions.push(
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in NODES {
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({ "name": "one", "tags": ["a"] })),
                common: match node {
                    "db0" => Common {
                        capture: captures([("item", "/docID")]),
                        ..on(node)
                    },
                    _ => on(node),
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

fn update(node: &str, input: &str) -> Actions {
    Request {
        request: format!(
            r#"mutation {{ update_Item(filter: {{name: {{_eq: "one"}}}}, input: {{{input}}}) {{ _docID }} }}"#
        )
        .into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn replicate(from: &str, to: &str) -> Actions {
    AddReplicator {
        target: to.into(),
        collections: vec!["Item".into()],
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// Both nodes eventually read `tags`.
fn both_read(tags: Value) -> Vec<Actions> {
    NODES
        .into_iter()
        .map(|node| {
            Request {
                request: "query { Item { tags } }".into(),
                expected_data: json!({ "Item": [{ "tags": tags.clone() }] }),
                common: Common {
                    eventually: Some(Eventually::default()),
                    ..on(node)
                },
                ..Default::default()
            }
            .into()
        })
        .collect()
}

fn both_read_nums(nums: Value) -> Vec<Actions> {
    NODES
        .into_iter()
        .map(|node| {
            Request {
                request: "query { Item { nums } }".into(),
                expected_data: json!({ "Item": [{ "nums": nums.clone() }] }),
                common: Common {
                    eventually: Some(Eventually::default()),
                    ..on(node)
                },
                ..Default::default()
            }
            .into()
        })
        .collect()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

/// A create with null writes no set block, so a replica reads the field as
/// null instead of treating a block of the wrong element kind as an empty set.
#[test]
#[mantra_macros::req_test("defra.set_crdt.field")]
fn a_null_set_create_replicates_as_null() {
    let mut actions: Vec<Actions> = Vec::new();
    for node in NODES {
        actions.push(
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: "type Item { name: String nums: [Int!] @crdt(type: set) }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "nums": null })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        replicate("db0", "db1"),
    ]);
    actions.extend(both_read_nums(json!(null)));
    run(integration_test::scenario_id!(), actions);
}

/// Concurrent adds of different elements both remain.
#[test]
#[mantra_macros::req_test("defra.set_crdt.merge")]
fn concurrent_adds_of_different_elements_both_remain() {
    let mut actions = shared_document();
    actions.extend([
        update("db0", r#"add: {tags: ["b"]}"#),
        update("db1", r#"add: {tags: ["c"]}"#),
        replicate("db0", "db1"),
        replicate("db1", "db0"),
    ]);
    actions.extend(both_read(json!(["a", "b", "c"])));
    run(integration_test::scenario_id!(), actions);
}

/// A remove and an add of the same element race; both nodes settle on the
/// same winner. Both blocks sit at the same priority with no shared parent, so
/// the add wins on its kind: an add beats a remove of one element at one
/// priority, whatever the operation IDs, which are digests.
#[test]
#[mantra_macros::req_test("defra.set_crdt.merge")]
fn a_concurrent_add_and_remove_of_one_element_converge() {
    let mut actions = shared_document();
    actions.extend([
        update("db0", r#"remove: {tags: ["a"]}"#),
        update("db1", r#"add: {tags: ["a"]}"#),
        replicate("db0", "db1"),
        replicate("db1", "db0"),
    ]);
    actions.extend(both_read(json!(["a"])));
    run(integration_test::scenario_id!(), actions);
}

/// A replacement stamps every element it names, one already present too, so
/// it wins against an older concurrent remove of that element: db1's
/// replacement sits a block above db0's remove. One that names exactly the
/// set it reads still writes.
#[test]
#[mantra_macros::req_test("defra.set_crdt.merge")]
fn a_replacement_wins_against_an_older_remove_of_an_element_it_keeps() {
    let mut actions = shared_document();
    actions.extend([
        update("db0", r#"remove: {tags: ["a"]}"#),
        update("db1", r#"add: {tags: ["b"]}"#),
        update("db1", r#"tags: ["a", "b"]"#),
        replicate("db0", "db1"),
        replicate("db1", "db0"),
    ]);
    actions.extend(both_read(json!(["a", "b"])));
    run(integration_test::scenario_id!(), actions);
}

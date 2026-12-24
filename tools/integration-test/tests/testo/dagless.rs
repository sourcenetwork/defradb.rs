//! `@dagless` collections (`defra.dagless`): only the current state of each
//! document is kept, with no commit history. Go has none, so go-http does not
//! run them.

mod access;
mod backup;
mod patch;
mod peers;
mod query;
mod refused;
mod write;

use integration_test::actions::{
    Actions, AddCollection, AddDoc, DeleteDoc, GetCollections, NewNode, Request, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// The CLI has no subscription stream.
const SUBSCRIBERS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

const USER: &str = "type User @dagless { name: String age: Int }";

fn run(actions: Vec<Actions>) {
    run_on(RUST, actions);
}

fn run_on(clients: &'static [ClientType], actions: Vec<Actions>) {
    TestCase {
        client_types: Some(clients),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn collection(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

/// A document of `collection`, its ID captured as `doc`.
fn add(collection: &str, doc: &str, doc_map: Value) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc_map),
        common: Common {
            capture: captures([(doc, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn update(collection: &str, doc: &str, doc_map: Value) -> Actions {
    UpdateDoc {
        collection: collection.into(),
        doc_id: Text::reference(doc),
        doc_map,
        expected_data: json!({}),
        ..Default::default()
    }
    .into()
}

fn delete(collection: &str, doc: &str) -> Actions {
    DeleteDoc {
        collection: collection.into(),
        doc_id: Text::reference(doc),
        ..Default::default()
    }
    .into()
}

fn request(query: impl Into<Text>, expected_data: Value) -> Actions {
    Request {
        request: query.into(),
        expected_data,
        ..Default::default()
    }
    .into()
}

fn refused_request(query: impl Into<Text>, expected_error: &str) -> Actions {
    Request {
        request: query.into(),
        expected_error: Some(expected_error.into()),
        ..Default::default()
    }
    .into()
}

/// The directive is recorded in the definition and is part of its identity:
/// the same type with and without it is two collections.
#[test]
#[mantra_macros::req_test("defra.dagless.directive")]
fn the_directive_is_recorded_and_makes_another_collection() {
    let mut actions = Vec::new();
    for node in ["db0", "db1", "db2"] {
        actions.push(
            NewNode {
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for (node, sdl) in [
        ("db0", USER),
        ("db1", USER),
        ("db2", "type User { name: String age: Int }"),
    ] {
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
        GetCollections {
            collection_name: Some("User".into()),
            expected_data: json!({ "collections": [m::object(json!({ "IsDagless": true }))] }),
            common: Common {
                capture: captures([("dagless", "/collections/0/CollectionID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("User".into()),
            expected_data: json!({ "collections": [
                m::object(json!({ "CollectionID": m::r("dagless") })),
            ] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("User".into()),
            expected_data: json!({ "collections": [m::all(json!([
                m::object(json!({ "CollectionID": m::not(m::r("dagless")) })),
                m::not(m::object(json!({ "IsDagless": true }))),
            ]))] }),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(RUST),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

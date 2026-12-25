//! A node with peers keeps its dagless collections to itself.

use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, AddReplicator, ConnectPeers,
    NewNode, Request, SyncDocs,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::{on, RUST};

/// A document of `collection` on `db0`, its ID captured as `name`.
fn add(collection: &str, name: &str) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(json!({ "name": name })),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..on("db0")
        },
        ..Default::default()
    }
    .into()
}

fn request(query: &str, expected_data: Value, common: Common) -> Actions {
    Request {
        request: query.into(),
        expected_data,
        common,
        ..Default::default()
    }
    .into()
}

/// A replicator of everything replicates every other collection; naming the
/// dagless one, to replicate, subscribe or sync, is refused.
#[test]
#[mantra_macros::req_test("defra.dagless.p2p")]
#[mantra_macros::req_test("defra.dagless.refused")]
fn it_is_never_replicated() {
    let needs = |operation: &str| {
        Some(format!(
            "collection Local is @dagless: it keeps no commit history, which {operation} needs"
        ))
    };
    let mut actions: Vec<Actions> = Vec::new();
    for node in ["db0", "db1"] {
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
                sdl: "type Shared { name: String } type Local @dagless { name: String }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        ConnectPeers {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        add("Local", "before"),
        AddReplicator {
            target: "db1".into(),
            collections: vec!["Local".into()],
            expected_error: needs("replication"),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: vec!["Local".into()],
            expected_error: needs("replication"),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        SyncDocs {
            collection: "Local".into(),
            doc_ids: vec![Text::reference("before")],
            concurrency: 1,
            expected_error: needs("a document sync"),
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
        add("Local", "after"),
        // Written last: once it has arrived, a dagless write would have too.
        add("Shared", "arrives"),
        request(
            "query { Shared { name } }",
            json!({ "Shared": [{ "name": "arrives" }] }),
            Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(20_000),
                    interval_millis: Some(100),
                }),
                ..on("db1")
            },
        ),
        request(
            "query { Local { name } }",
            json!({ "Local": [] }),
            on("db1"),
        ),
        request(
            "query { Local(order: {name: DESC}) { name } }",
            json!({ "Local": [{ "name": "before" }, { "name": "after" }] }),
            on("db0"),
        ),
    ]);
    TestCase {
        client_types: Some(RUST),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

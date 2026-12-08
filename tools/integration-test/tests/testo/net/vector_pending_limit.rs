//! A deferred vector index's positive `pendingLimit` bounds the receiving
//! node's own writers only: a document a peer replicates lands on a receiver
//! whose pending set is at its limit, and is found by a similarity search.
//!
//! The receiver's drain runs as soon as its own write commits, so by the time
//! the replicated document arrives its pending set may already have room;
//! this scenario checks the end-to-end path, and
//! `db::merge::deferred_vector_limit` merges at a held limit.
//!
//! Go clients are left out: the `deferred` object is Go's proposal
//! sourcenetwork/defradb#5328, which the Go release the go-http client runs
//! does not have.

use integration_test::actions::{
    Actions, AddCollection, AddReplicator, NewNode, Request, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const AUTHOR: &str = "db0";
const RECEIVER: &str = "db1";
const SDL: &str = "type User { name: String vector: [Float32!] @index(vector: {dimensions: 3, hnsw: {metric: COSINE}, maintenance: DEFERRED, deferred: {pendingLimit: 1}}) }";

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// `node` adds `name`, again until its own drain has made room: the author
/// is held to its limit as well, and a refused attempt changes nothing.
fn add_once_drained(node: &str, name: &str) -> Actions {
    Request {
        request: format!(
            r#"mutation {{ add_User(input: {{name: "{name}", vector: [1, 0, 0]}}) {{ _docID }} }}"#
        )
        .into(),
        expected_data: json!({ "add_User": [{ "_docID": m::doc_id() }] }),
        common: Common {
            capture: captures([(name, "/data/add_User/0/_docID")]),
            eventually: Some(Eventually {
                timeout_millis: Some(10_000),
                interval_millis: Some(20),
            }),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.maintenance.pending-limit")]
fn a_replicated_document_lands_on_a_receiver_at_its_pending_limit() {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            network: true,
            common: on(AUTHOR),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    ];
    for node in [AUTHOR, RECEIVER] {
        actions.push(
            AddCollection {
                sdl: SDL.into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in [AUTHOR, RECEIVER] {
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
        add_once_drained(RECEIVER, "local"),
        AddReplicator {
            target: RECEIVER.into(),
            common: on(AUTHOR),
            ..Default::default()
        }
        .into(),
        add_once_drained(AUTHOR, "remote"),
        WaitForSync {
            doc_id: Some(Text::reference("remote")),
            common: Common {
                capture: captures([("head", "/cid")]),
                ..on(AUTHOR)
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("remote")),
            cid: Some(Text::reference("head")),
            expected_data: json!({}),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User(order: {name: ASC}) { name } }".into(),
            expected_data: json!({ "User": [{"name": "local"}, {"name": "remote"}] }),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User(order: {_alias: {sim: DESC}}, limit: 2) { name sim: SIMILARITY(vector: {vector: [1, 0, 0]}) } }".into(),
            expected_data: json!({ "User": m::unordered(json!(["local", "remote"]
                .map(|name| json!({ "name": name, "sim": m::similarity_score("COSINE", json!([1, 0, 0]), json!([1, 0, 0])) })))) }),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

//! Read through the embedded node's real HTTP adapter, including transaction binding.

use std::net::TcpListener;
use std::time::Duration;

use defra_node::{HttpConfig, Node};
use integration_test::multiplier::{add_indexes, TestMultiplier};
use integration_test::test_case::State;
use serde::Serialize;
use serde_json::{json, Value};
use testo::prelude::*;

#[derive(Clone, Debug, Serialize)]
struct DocumentGet;

impl Action for DocumentGet {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state.block_on(edge.spawn(check(edge.clone()))).unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.http.document_leaves")]
fn a_document_get_returns_the_same_leaves_as_graphql() {
    testo::action::execute::<State, DocumentGet, DocumentGet>(
        State::default(),
        &[ActionInstance::Sync(DocumentGet)],
    );
}

async fn query(node: &Node, request: &str) -> Value {
    let response = node.execute(request).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.unwrap()
}

async fn check(edge: edge::Edge) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}/api/v0", listener.local_addr().unwrap());
    let node = Node::builder()
        .with_http(HttpConfig::with_listener(listener).unwrap())
        .build()
        .await
        .unwrap();
    let mut sdl = String::from(
        "type Sample { label: String readings: [Int] tags: [String!] notes: [Note] }
         type Note { sample: Sample text: String }",
    );
    for TestMultiplier::SecondaryIndex(_) in TestMultiplier::active() {
        sdl = add_indexes(&sdl);
    }
    node.add_collection(&sdl).await.unwrap();
    let added = query(
        &node,
        r#"mutation { add_Sample(input: {label: "trial", readings: [3, null, 1], tags: []}) { _docID } }"#,
    )
    .await;
    let id = added["add_Sample"][0]["_docID"].as_str().unwrap();
    let note = query(
        &node,
        &format!(
            r#"mutation {{ add_Note(input: {{_sampleID: "{id}", text: "linked"}}) {{ _docID }} }}"#
        ),
    )
    .await;
    let missing = note["add_Note"][0]["_docID"].as_str().unwrap();
    let selected = query(
        &node,
        &format!(r#"{{ Sample(docID: "{id}") {{ _docID label readings tags }} }}"#),
    )
    .await;
    let leaves = &selected["Sample"][0];
    assert_eq!(
        leaves,
        &json!({"_docID": id, "label": "trial", "readings": [3, null, 1], "tags": []})
    );

    let client = net::http::Client::builder(edge)
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let txn: Value = client
        .post(format!("{api}/tx?read_only=true"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let txn = txn["id"].to_string();
    for transaction in [None, Some(&txn)] {
        for (doc, status, expected) in [
            (
                missing,
                404,
                &json!({"error": format!("document not found or not authorized: {missing}")}),
            ),
            (id, 200, leaves),
        ] {
            let mut request = client.get(format!("{api}/collections/Sample/document/{doc}"));
            if let Some(tx) = transaction {
                request = request.header("x-defradb-tx", tx.as_str());
            }
            let response = request.send().await.unwrap();
            let actual = response.status().as_u16();
            let body = response.json::<Value>().await.unwrap();
            assert_eq!(actual, status, "{body}");
            assert_eq!(&body, expected);
        }
    }
    client
        .delete(format!("{api}/tx/{txn}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    node.shutdown().await.unwrap();
}

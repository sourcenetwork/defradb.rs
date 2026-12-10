//! Shared helpers for the chunk tests.

use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, AddReplicator, AdmissionSpec,
    NewNode, Request, WaitForPeersEvents,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

pub const SCHEMA: &str = r#"type Article {
    title: String
    body: String @chunk(maxChars: 64)
}"#;

pub const CHUNKS: &str = "Article__body_chunk";

/// A body of `n` short paragraphs about `topic`.
pub fn body(n: usize, topic: &str) -> String {
    (0..n)
        .map(|i| format!("Paragraph {i} is about {topic} and nothing else."))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The chunk texts of `body`. A chunk keeps the blank line that follows its paragraph.
pub fn texts(body: &str) -> Vec<Value> {
    body.split_inclusive("\n\n")
        .map(|text| json!(text))
        .collect()
}

/// `Article__body_chunk` holds exactly the chunks of `bodies`, one set per parent.
pub fn chunk_texts_are(bodies: &[&str], node: Option<&str>) -> Actions {
    let rows: Vec<Value> = bodies
        .iter()
        .flat_map(|body| texts(body))
        .map(|text| json!({ "text": text }))
        .collect();
    let mut common = on(node);
    common.unordered = vec![format!("/data/{CHUNKS}")];
    Request {
        request: format!("query {{ {CHUNKS} {{ text }} }}").into(),
        expected_data: json!({ CHUNKS: rows }),
        common,
        ..Default::default()
    }
    .into()
}

/// `body` escaped for a GraphQL string.
pub fn gql(body: &str) -> String {
    body.replace('\n', "\\n")
}

pub fn add_article_collection() -> Actions {
    AddCollection {
        sdl: SCHEMA.into(),
        ..Default::default()
    }
    .into()
}

pub fn on(node: Option<&str>) -> Common {
    Common {
        node: node.map(str::to_owned),
        ..Default::default()
    }
}

/// Adds an article with `body`, naming its docID `capture`.
pub fn add_article(body: &str, capture: &str) -> Actions {
    add_article_on(body, capture, None)
}

pub fn add_article_on(body: &str, capture: &str, node: Option<&str>) -> Actions {
    let mut common = on(node);
    common.retry = true;
    common.capture = captures([(capture, "/docID")]);
    AddDoc {
        collection: "Article".into(),
        doc_map: Some(json!({ "title": "t", "body": body })),
        common,
        ..Default::default()
    }
    .into()
}

/// Updates the body of the article named `capture` through GraphQL.
pub fn update_article(capture: &str, body: &str) -> Actions {
    update_article_on(capture, body, None)
}

pub fn update_article_on(capture: &str, body: &str, node: Option<&str>) -> Actions {
    Request {
        request: Text::concat([
            Text::from(r#"mutation { update_Article(docID: ""#),
            Text::reference(capture),
            Text::from(format!(
                r#"", input: {{body: "{}"}}) {{ _docID }} }}"#,
                gql(body)
            )),
        ]),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// Reads the `n` visible chunk hashes in hash order and names them
/// `<prefix>1` to `<prefix><n>`.
pub fn read_chunks(prefix: &str, n: usize, node: Option<&str>) -> Actions {
    let names: Vec<(String, String)> = (1..=n)
        .map(|i| {
            (
                format!("{prefix}{i}"),
                format!("/data/{CHUNKS}/{}/hash", i - 1),
            )
        })
        .collect();
    let mut common = on(node);
    common.capture = names.into_iter().collect();
    Request {
        request: format!("query {{ {CHUNKS}(order: {{hash: ASC}}) {{ hash }} }}").into(),
        expected_data: json!({ CHUNKS: integration_test::m::length(n as u64) }),
        common,
        ..Default::default()
    }
    .into()
}

/// The visible chunks are exactly the `n` hashes `read_chunks` named.
pub fn chunks_are_listed(prefix: &str, n: usize, node: Option<&str>) -> Actions {
    let hashes: Vec<Value> = (1..=n)
        .map(|i| json!({ "hash": integration_test::m::r(&format!("{prefix}{i}")) }))
        .collect();
    let mut common = on(node);
    common.unordered = vec![format!("/data/{CHUNKS}")];
    Request {
        request: format!("query {{ {CHUNKS} {{ hash }} }}").into(),
        expected_data: json!({ CHUNKS: hashes }),
        common,
        ..Default::default()
    }
    .into()
}

pub fn no_chunks(node: Option<&str>) -> Actions {
    Request {
        request: format!("query {{ {CHUNKS} {{ hash }} }}").into(),
        expected_data: json!({ CHUNKS: [] }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// Polls a read until the peer has caught up.
pub fn eventually(action: Actions) -> Actions {
    eventually_with_timeout(action, None)
}

/// Polls a read until the peer has caught up, with an explicit timeout.
pub fn eventually_with_timeout(action: Actions, timeout_millis: Option<u64>) -> Actions {
    match action {
        Actions::Request(mut request) => {
            request.common.eventually = Some(Eventually {
                timeout_millis,
                ..Eventually::default()
            });
            request.into()
        }
        other => other,
    }
}

/// Two networked nodes, `db0` pushing `collections` to `db1`, both with the Article collection.
pub fn replicated_pair(collections: &[&str]) -> Vec<Actions> {
    replicated_pair_with(SCHEMA.into(), collections)
}

/// [`replicated_pair`] with the Article collection declared by `sdl`.
pub fn replicated_pair_with(sdl: Text, collections: &[&str]) -> Vec<Actions> {
    pair(sdl, collections, None)
}

/// `replicated_pair`, with `db1` admitting what it is sent under `admission`.
pub fn replicated_pair_into(
    collections: &[&str],
    admission: Option<AdmissionSpec>,
) -> Vec<Actions> {
    pair(SCHEMA.into(), collections, admission)
}

fn pair(sdl: Text, collections: &[&str], admission: Option<AdmissionSpec>) -> Vec<Actions> {
    let names: Vec<String> = collections.iter().map(|name| (*name).to_owned()).collect();
    let mut actions: Vec<Actions> = Vec::new();
    for node in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                admission: (node == "db1")
                    .then(|| admission.clone().map(Box::new))
                    .flatten(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in ["db0", "db1"] {
        actions.push(
            AddCollection {
                sdl: sdl.clone(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in ["db0", "db1"] {
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in ["db0", "db1"] {
        actions.push(
            AddCollectionSubscription {
                collections: names.clone(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        AddReplicator {
            target: "db1".into(),
            collections: names,
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions
}

/// A case whose nodes are all named by its actions.
pub fn without_default_node(actions: Vec<Actions>) -> TestCase {
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case
}

/// Runs a request inside explicit transaction `txn`.
pub fn in_txn(action: Actions, txn: usize) -> Actions {
    match action {
        Actions::Request(mut request) => {
            request.txn = Some(txn);
            request.into()
        }
        other => other,
    }
}

/// Runs a read as client identity `seed`.
pub fn as_identity(action: Actions, seed: u64) -> Actions {
    match action {
        Actions::Request(mut request) => {
            request.common.identity_seed = Some(seed);
            request.into()
        }
        other => other,
    }
}

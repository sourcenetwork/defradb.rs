//! A node that merges a chunk's blocks in turns names it as its writer does
//! (`defra.chunk.replicate.turns`).

use integration_test::actions::{
    Actions, AddCollection, AddReplicator, NewNode, Request, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{Common, Text};
use integration_test::ClientType;
use serde_json::{json, Value};

use super::replicate_concurrent::{connect, sync};
use super::support::{
    add_article_on, body, eventually, on, texts, update_article_on, without_default_node, CHUNKS,
    SCHEMA,
};

const PARAGRAPHS: usize = 2;

/// Two networked nodes; `db1` merges any history of more than one block in turns.
fn two_nodes() -> Vec<Actions> {
    let mut actions = vec![
        NewNode {
            network: true,
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            start_args: vec!["--max-merge-depth".into(), "1".into()],
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    ];
    for node in ["db0", "db1"] {
        actions.push(
            AddCollection {
                sdl: SCHEMA.into(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

/// `node` shows exactly the chunks of `text`, each `_docID` named after `prefix`.
fn shows(node: &str, text: &str, prefix: &str) -> Actions {
    let rows: Vec<Value> = texts(text)
        .into_iter()
        .enumerate()
        .map(|(i, chunk)| json!({ "_docID": m::same(&format!("{prefix}{i}")), "text": chunk }))
        .collect();
    eventually(
        Request {
            request: format!("query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID text }} }}").into(),
            expected_data: json!({ CHUNKS: rows }),
            common: on(Some(node)),
            ..Default::default()
        }
        .into(),
    )
}

/// `node` stored `count` chunk documents. It shows none of them before their article.
fn arrived(node: &str, count: usize) -> Actions {
    eventually(
        Request {
            request: format!(
                r#"query {{ _documentArrivals(collection: "{CHUNKS}", after: "0") {{ head }} }}"#
            )
            .into(),
            expected_data: json!({ "_documentArrivals": { "head": count.to_string() } }),
            common: Common {
                node: Some(node.to_string()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    )
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.turns")]
fn a_chunk_whose_delete_merges_in_turns_keeps_the_writers_id() {
    let rivers = body(PARAGRAPHS, "rivers");
    let mountains = body(PARAGRAPHS, "mountains");
    let mut actions = two_nodes();
    actions.extend([
        add_article_on(&rivers, "article", Some("db0")),
        shows("db0", &rivers, "rivers"),
        update_article_on("article", &mountains, Some("db0")),
        shows("db0", &mountains, "mountains"),
        connect(),
        // Each rivers chunk arrives as its delete, with its first block behind it.
        AddReplicator {
            target: "db1".into(),
            collections: vec![CHUNKS.into()],
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        arrived("db1", 2 * PARAGRAPHS),
        add_article_on(&rivers, "copy", Some("db1")),
        shows("db1", &rivers, "rivers"),
        sync("Article", vec![Text::reference("article")], "db1"),
        shows("db1", &mountains, "mountains"),
    ]);
    let mut case = without_default_node(actions);
    // `_documentArrivals` is defradb.rs only.
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}

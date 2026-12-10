//! A chunk's `_docID` does not depend on its vector, so nodes whose models
//! give different vectors name each chunk the same (`defra.chunk.embed.same_id`).

use integration_test::actions::{
    embedding_of, Actions, AddCollection, NewNode, Request, WaitForPeersEvents, MODEL_CAPTURE,
};
use integration_test::m;
use integration_test::scenario::Text;
use serde_json::{json, Value};

use super::embed_support::{chunks_of, embedding_input, model_embedded, vectors_written};
use super::replicate_concurrent::{connect, sync};
use super::support::{add_article_on, body, eventually, on, without_default_node, CHUNKS};

const PARAGRAPHS: usize = 3;
const TOPIC: &str = "rivers";

/// `Article` with its chunks embedded by the test's model, at the URL each node is given.
fn schema() -> Text {
    Text::concat([
        Text::from(
            r#"type Article {
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: ""#,
        ),
        Text::reference(MODEL_CAPTURE),
        Text::from(
            r#"") @index(vector: {dimensions: 3})
            }"#,
        ),
    ])
}

/// A networked node whose model moves every vector by `shift`.
fn node(name: &str, shift: u32) -> [Actions; 3] {
    [
        NewNode {
            network: true,
            embedding_shift: Some(shift),
            common: on(Some(name)),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: schema(),
            common: on(Some(name)),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(Some(name)),
            ..Default::default()
        }
        .into(),
    ]
}

/// The vector the model moved by `shift` gives `chunk`.
fn vector(chunk: &str, shift: f64) -> Vec<f64> {
    embedding_of(&embedding_input(chunk))
        .into_iter()
        .map(|value| value + shift)
        .collect()
}

/// `node` shows exactly one chunk per paragraph, in text order, each `_docID`
/// named `chunk<i>` and each vector the model moved by `shift` gives.
fn chunks_on(name: &str, shift: f64) -> Actions {
    let rows: Vec<Value> = chunks_of(PARAGRAPHS, TOPIC)
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            json!({
                "_docID": m::same(&format!("chunk{i}")),
                "text": chunk,
                "body_v": vector(chunk, shift),
            })
        })
        .collect();
    eventually(
        Request {
            request: format!("query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID text body_v }} }}")
                .into(),
            expected_data: json!({ CHUNKS: rows }),
            common: on(Some(name)),
            ..Default::default()
        }
        .into(),
    )
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.same_id")]
fn nodes_whose_models_differ_give_a_chunk_the_same_id() {
    let text = body(PARAGRAPHS, TOPIC);
    let mut actions = vec![model_embedded(&[])];
    actions.extend(node("db0", 0));
    actions.extend(node("db1", 1));
    actions.extend([
        add_article_on(&text, "article", Some("db0")),
        add_article_on(&text, "copy", Some("db1")),
        vectors_written(Some("db0")),
        vectors_written(Some("db1")),
        chunks_on("db0", 0.0),
        chunks_on("db1", 1.0),
        connect(),
        sync("Article", vec![Text::reference("article")], "db1"),
        sync("Article", vec![Text::reference("article")], "db0"),
        // Of two vectors the register keeps the one with the greater bytes.
        chunks_on("db1", 1.0),
        chunks_on("db0", 1.0),
    ]);
    without_default_node(actions).execute();
}

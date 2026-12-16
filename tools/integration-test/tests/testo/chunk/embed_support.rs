//! Shared helpers for the chunk embedding tests: a schema whose chunks are
//! embedded by the test's own model.

use integration_test::actions::{
    embedding_of, Actions, AddCollection, EmbeddingModel, EmbeddingStatus, Request,
    EMBEDDING_CAPTURE,
};
use integration_test::m;
use integration_test::scenario::{Common, Eventually, Text};
use serde_json::{json, Value};

use super::support::{on, CHUNKS};

/// `Article` with its body chunked and each chunk embedded, under `policy`
/// when one is given.
pub fn embedded_schema(policy: Option<&str>) -> Text {
    article_schema(policy, "dimensions: 3", "", "")
}

/// [`embedded_schema`] with `index` as the vector index's arguments, `fields`
/// added to `Article`, and `types` after it.
pub fn article_schema(policy: Option<&str>, index: &str, fields: &str, types: &str) -> Text {
    let directive = match policy {
        Some(capture) => Text::concat([
            Text::from(r#"@policy(id: ""#),
            Text::reference(capture),
            Text::from(r#"", resource: "users")"#),
        ]),
        None => Text::from(""),
    };
    Text::concat([
        Text::from("type Article "),
        directive,
        Text::from(format!(
            r#" {{
                title: String
                {fields}
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], "#
        )),
        Text::reference(EMBEDDING_CAPTURE),
        Text::from(format!(
            r#") @index(vector: {{{index}}})
            }}
            {types}"#
        )),
    ])
}

pub fn add_embedded_collection(node: Option<&str>) -> Actions {
    AddCollection {
        sdl: embedded_schema(None),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// Starts the test's model, or reads what it embedded since the last call:
/// exactly `texts`, in any order.
pub fn model_embedded(texts: &[String]) -> Actions {
    EmbeddingModel {
        expected_data: json!({ "embedded": texts }),
        common: Common {
            unordered: vec!["/embedded".into()],
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// How long a node may take to embed what it owes, on a busy machine.
const EMBED_TIMEOUT_MILLIS: u64 = 60_000;

/// The embedding status of the chunks on `node` right now.
pub fn embedding_status(expected: Value, node: Option<&str>) -> Actions {
    status(expected, on(node))
}

/// Waits until the embedding status of the chunks on `node` is `expected`.
pub fn embedding_status_becomes(expected: Value, node: Option<&str>) -> Actions {
    embedding_status_within(expected, EMBED_TIMEOUT_MILLIS, node)
}

/// [`embedding_status_becomes`], given up on after `millis`.
pub fn embedding_status_within(expected: Value, millis: u64, node: Option<&str>) -> Actions {
    let mut common = on(node);
    common.eventually = Some(Eventually {
        timeout_millis: Some(millis),
        ..Default::default()
    });
    status(expected, common)
}

fn status(expected: Value, common: Common) -> Actions {
    EmbeddingStatus {
        collection: CHUNKS.into(),
        expected_data: expected,
        common,
        ..Default::default()
    }
    .into()
}

/// Waits until `node` owes no chunk a vector.
pub fn vectors_written(node: Option<&str>) -> Actions {
    vectors_written_as(None, node)
}

/// Waits until `node` owes no chunk a vector, reading the status as `identity` since NAC requires it.
pub fn vectors_written_as(identity: Option<u64>, node: Option<&str>) -> Actions {
    let mut common = on(node);
    common.identity_seed = identity;
    common.eventually = Some(Eventually {
        timeout_millis: Some(EMBED_TIMEOUT_MILLIS),
        ..Default::default()
    });
    status(json!({ "pending": 0, "failing": 0 }), common)
}

pub fn model_holds(holding: bool) -> Actions {
    EmbeddingModel {
        holding: Some(holding),
        ..Default::default()
    }
    .into()
}

/// Waits until the model holds back a request, so the drain has planned it.
pub fn model_is_asked() -> Actions {
    EmbeddingModel {
        awaits_request: true,
        ..Default::default()
    }
    .into()
}

/// The text the model is asked to embed for a chunk: its text and a newline.
pub fn embedding_input(chunk: &str) -> String {
    format!("{chunk}\n")
}

/// Paragraph `i` about `topic`, as a chunk holds it: every paragraph but the
/// last keeps its blank line.
pub fn paragraph(i: usize, topic: &str, last: bool) -> String {
    let text = format!("Paragraph {i} is about {topic} and nothing else.");
    match last {
        true => text,
        false => format!("{text}\n\n"),
    }
}

/// The chunks of `super::support::body(n, topic)`, as stored.
pub fn chunks_of(n: usize, topic: &str) -> Vec<String> {
    (0..n).map(|i| paragraph(i, topic, i + 1 == n)).collect()
}

/// Every chunk holds exactly `chunks`, none with a vector yet.
pub fn chunks_have_no_vectors(chunks: &[String], node: Option<&str>) -> Actions {
    let expected: Vec<Value> = chunks
        .iter()
        .map(|text| json!({ "text": text, "body_v": null }))
        .collect();
    let mut common = on(node);
    common.unordered = vec![format!("/data/{CHUNKS}")];
    Request {
        request: format!("query {{ {CHUNKS} {{ text body_v }} }}").into(),
        expected_data: json!({ CHUNKS: expected }),
        common,
        ..Default::default()
    }
    .into()
}

/// Every chunk holds exactly `chunks`, each with the model's vector of its
/// text but those whose text holds one of `without`, which have none.
pub fn chunks_have_vectors_but(chunks: &[String], without: &[&str]) -> Actions {
    let rows: Vec<Value> = chunks
        .iter()
        .map(
            |text| match without.iter().any(|part| text.contains(part)) {
                true => json!({ "text": text, "body_v": null }),
                false => json!({ "text": text, "body_v": embedding_of(&embedding_input(text)) }),
            },
        )
        .collect();
    Request {
        request: format!("query {{ {CHUNKS} {{ text body_v }} }}").into(),
        expected_data: json!({ CHUNKS: rows }),
        common: Common {
            unordered: vec![format!("/data/{CHUNKS}")],
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Every chunk holds exactly `chunks`, each with the model's vector of its text.
pub fn chunks_have_vectors(chunks: &[String], node: Option<&str>) -> Actions {
    let expected: Vec<Value> = chunks
        .iter()
        .map(|text| json!({ "text": text, "body_v": embedding_of(&embedding_input(text)) }))
        .collect();
    let mut common = on(node);
    common.unordered = vec![format!("/data/{CHUNKS}")];
    Request {
        request: format!("query {{ {CHUNKS} {{ text body_v }} }}").into(),
        expected_data: json!({ CHUNKS: expected }),
        common,
        ..Default::default()
    }
    .into()
}

/// Matches the chunk scan under an explained similarity query's source join.
pub fn source_scan(doc_fetches: u64, field_fetches: u64, index_fetches: u64) -> Value {
    let metrics = m::object(json!({
        "docFetches": doc_fetches,
        "fieldFetches": field_fetches,
        "indexFetches": index_fetches,
    }));
    let operation = [
        "scanNode",
        "root",
        "typeJoinOne",
        "typeIndexJoin",
        "selectNode",
        "permissionFilterNode",
        "similarityNode",
        "orderNode",
        "limitNode",
        "selectTopNode",
    ]
    .into_iter()
    .fold(metrics, |child, key| m::object(json!({key: child})));
    json!({"explain": m::object(json!({"executionSuccess": true, "operationNode": [operation]}))})
}

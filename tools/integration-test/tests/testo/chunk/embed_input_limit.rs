//! The model's input limit sizes chunks and truncates provider requests
//! (`defra.chunk.embed.input_limit`).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, EmbeddingModel, Request, EMBEDDING_CAPTURE, OLLAMA_CAPTURE,
};
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::CHUNKS;

const BODY: &str = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty";

fn raw_schema(max_tokens: Option<u32>) -> Text {
    schema_with(EMBEDDING_CAPTURE, max_tokens)
}

fn schema_with(provider: &str, max_tokens: Option<u32>) -> Text {
    let limit = max_tokens
        .map(|tokens| format!(", maxTokens: {tokens}"))
        .unwrap_or_default();
    Text::concat([
        Text::from(
            r#"type Article { body: String body_v: [Float32!] @embedding(fields: ["body"], "#,
        ),
        Text::reference(provider),
        Text::from(format!("{limit}) }}")),
    ])
}

fn add_raw_article(max_tokens: Option<u32>) -> Vec<Actions> {
    vec![
        EmbeddingModel {
            max_input_tokens: Some(8),
            expected_data: json!({ "embedded": [] }),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: raw_schema(max_tokens),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "body": "abcdefghijklmnop" })),
            ..Default::default()
        }
        .into(),
    ]
}

fn model_embedded(text: &str) -> EmbeddingModel {
    EmbeddingModel {
        expected_data: json!({ "embedded": [text] }),
        ..Default::default()
    }
}

fn chunks_at(max_chars: usize) -> (Vec<String>, Vec<serde_json::Value>) {
    let chunks = chunk_split::split::split(
        BODY,
        &chunk_split::split::ChunkConfig::new(
            chunk_split::split::SplitterVersion::CURRENT.number(),
            max_chars,
            0,
        )
        .unwrap(),
    );
    let inputs = chunks
        .iter()
        .map(|chunk| {
            let mut text = format!("{}\n", chunk.text);
            text.truncate(max_chars);
            text
        })
        .collect();
    let rows = chunks
        .iter()
        .map(|chunk| json!({ "text": chunk.text }))
        .collect();
    (inputs, rows)
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn a_provider_reported_limit_truncates_the_request() {
    let mut actions = add_raw_article(None);
    actions.push(model_embedded("abcdefgh").into());
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn an_ollama_reported_limit_truncates_the_request() {
    TestCase::from_actions(vec![
        EmbeddingModel {
            max_input_tokens: Some(8),
            expected_data: json!({ "embedded": [] }),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: schema_with(OLLAMA_CAPTURE, None),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "body": "abcdefghijklmnop" })),
            ..Default::default()
        }
        .into(),
        model_embedded("abcdefgh").into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn an_explicit_limit_overrides_the_provider() {
    let mut actions = add_raw_article(Some(7));
    actions.push(model_embedded("abcdefg").into());
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn an_explicit_limit_sizes_the_default_chunks() {
    let (inputs, rows) = chunks_at(100);
    let unordered = Common {
        unordered: vec![format!("/data/{CHUNKS}")],
        ..Default::default()
    };

    TestCase::from_actions(vec![
        EmbeddingModel {
            expected_data: json!({ "embedded": [] }),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Article { body: String @chunk body_v: [Float32!] @embedding(fields: ["body"], "#),
                Text::reference(EMBEDDING_CAPTURE),
                Text::from(r#", maxTokens: 100) }"#),
            ]),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "body": BODY })),
            ..Default::default()
        }
        .into(),
        EmbeddingModel {
            expected_data: json!({ "embedded": inputs }),
            common: Common {
                unordered: vec!["/embedded".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ {CHUNKS} {{ text }} }}").into(),
            expected_data: json!({ CHUNKS: rows }),
            common: unordered,
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn an_explicit_chunk_width_is_capped_by_the_model_limit() {
    let (inputs, rows) = chunks_at(100);
    let unordered = Common {
        unordered: vec![format!("/data/{CHUNKS}")],
        ..Default::default()
    };

    TestCase::from_actions(vec![
        EmbeddingModel {
            expected_data: json!({ "embedded": [] }),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(
                    r#"type Article { body: String @chunk(maxChars: 200) body_v: [Float32!] @embedding(fields: ["body"], "#,
                ),
                Text::reference(EMBEDDING_CAPTURE),
                Text::from(r#", maxTokens: 100) }"#),
            ]),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "body": BODY })),
            ..Default::default()
        }
        .into(),
        EmbeddingModel {
            expected_data: json!({ "embedded": inputs }),
            common: Common {
                unordered: vec!["/embedded".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ {CHUNKS} {{ text }} }}").into(),
            expected_data: json!({ CHUNKS: rows }),
            common: unordered,
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

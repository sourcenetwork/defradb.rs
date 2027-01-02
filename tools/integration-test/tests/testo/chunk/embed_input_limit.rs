//! A text goes to the model whole, and is cut only when the provider refuses
//! it as too long; a field's `maxTokens` cuts it first and sizes its chunks
//! (`defra.chunk.embed.input_limit`).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, EmbeddingModel, Request, EMBEDDING_CAPTURE, OLLAMA_CAPTURE,
};
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::vectors_written;
use super::support::CHUNKS;

const BODY: &str = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty";

/// Accented words, so a chunk's UTF-8 length is well past its characters.
const ACCENTED: &str = "été café naïve façade crème brûlée déjà vu jalapeño piñata über straße garçon frère pâté forêt rôle señor año niño mañana";

/// The text an article's source sends: its body and a newline.
const SENT: &str = "abcdefghijklmnop\n";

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

/// The model as `model` sets it up, then an article whose source is [`SENT`].
fn add_article(model: EmbeddingModel, provider: &str, max_tokens: Option<u32>) -> Vec<Actions> {
    add_article_failing(model, provider, max_tokens, None)
}

fn add_article_failing(
    model: EmbeddingModel,
    provider: &str,
    max_tokens: Option<u32>,
    expected_error: Option<&str>,
) -> Vec<Actions> {
    vec![
        EmbeddingModel {
            expected_data: json!({ "embedded": [] }),
            ..model
        }
        .into(),
        AddCollection {
            sdl: schema_with(provider, max_tokens),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "body": "abcdefghijklmnop" })),
            expected_error: expected_error.map(str::to_owned),
            ..Default::default()
        }
        .into(),
    ]
}

fn model_saw(embedded: &[&str], refused: &[&str]) -> EmbeddingModel {
    let expected_data = match refused {
        [] => json!({ "embedded": embedded }),
        refused => json!({ "embedded": embedded, "refused": refused }),
    };
    EmbeddingModel {
        expected_data,
        ..Default::default()
    }
}

fn limited(max_input_tokens: u32) -> EmbeddingModel {
    EmbeddingModel {
        max_input_tokens: Some(max_input_tokens),
        ..Default::default()
    }
}

fn unreported(limit: u32) -> EmbeddingModel {
    EmbeddingModel {
        unreported_limit: Some(limit),
        ..Default::default()
    }
}

fn named_with_commas(limit: u32) -> EmbeddingModel {
    EmbeddingModel {
        unreported_limit: Some(limit),
        refusal_names_limit: Some(true),
        ..Default::default()
    }
}

/// The texts `body`'s chunks at `max_chars` send, each cut to `max_chars`
/// characters as `maxTokens` cuts it, and their rows.
fn chunks_of(body: &str, max_chars: usize) -> (Vec<String>, Vec<serde_json::Value>) {
    let chunks = chunk_split::split::split(
        body,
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
            format!("{}\n", chunk.text)
                .chars()
                .take(max_chars)
                .collect()
        })
        .collect();
    let rows = chunks
        .iter()
        .map(|chunk| json!({ "text": chunk.text }))
        .collect();
    (inputs, rows)
}

fn chunks_at(max_chars: usize) -> (Vec<String>, Vec<serde_json::Value>) {
    chunks_of(BODY, max_chars)
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn a_text_that_fits_is_sent_whole() {
    let mut actions = add_article(limited(64), EMBEDDING_CAPTURE, None);
    actions.push(model_saw(&[SENT], &[]).into());
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn a_refused_text_is_cut_to_the_reported_limit_and_sent_again() {
    let mut actions = add_article(limited(8), EMBEDDING_CAPTURE, None);
    actions.push(model_saw(&["abcdefgh"], &[SENT]).into());
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn an_ollama_refusal_is_cut_to_the_reported_limit() {
    let mut actions = add_article(limited(8), OLLAMA_CAPTURE, None);
    actions.push(model_saw(&["abcdefgh"], &[SENT]).into());
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn a_comma_grouped_refusal_limit_is_read_whole() {
    let body = "a".repeat(1100);
    let sent = format!("{body}\n");
    let cut: String = sent.chars().take(1024).collect();

    TestCase::from_actions(vec![
        EmbeddingModel {
            expected_data: json!({ "embedded": [] }),
            ..named_with_commas(1024)
        }
        .into(),
        AddCollection {
            sdl: schema_with(EMBEDDING_CAPTURE, None),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "body": body })),
            ..Default::default()
        }
        .into(),
        model_saw(&[&cut], &[&sent]).into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn a_model_with_no_known_limit_is_never_cut() {
    let mut actions = add_article_failing(
        unreported(8),
        EMBEDDING_CAPTURE,
        None,
        Some("input too long"),
    );
    actions.push(model_saw(&[], &[SENT]).into());
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn a_refused_text_is_sent_again_at_most_twice() {
    // `maxTokens: 16` cuts the text to 16 characters first; the model takes
    // 4 bytes but says nothing of it, so the cut to 16 bytes and then to 8 are
    // refused too, and the third refusal is the answer.
    let mut actions = add_article_failing(
        unreported(4),
        EMBEDDING_CAPTURE,
        Some(16),
        Some("input too long"),
    );
    actions.push(model_saw(&[], &["abcdefghijklmnop", "abcdefghijklmnop", "abcdefgh"]).into());
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn a_fitting_text_in_a_refused_batch_is_sent_whole() {
    // One request carries both texts; the model, whose tokens are
    // characters, refuses it for the long one alone. The short one is six
    // characters but eleven bytes, so a byte cut to the limit of 8 would cut
    // it: it must go whole.
    TestCase::from_actions(vec![
        EmbeddingModel {
            expected_data: json!({ "embedded": [] }),
            ..limited(8)
        }
        .into(),
        AddCollection {
            sdl: schema_with(EMBEDDING_CAPTURE, None),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            docs: Some(vec![
                json!({ "body": "ééééé" }),
                json!({ "body": "abcdefghijklmnop" }),
            ]),
            ..Default::default()
        }
        .into(),
        EmbeddingModel {
            expected_data: json!({
                "embedded": ["ééééé\n", "abcdefgh"],
                "refused": [SENT, SENT],
            }),
            common: Common {
                unordered: vec!["/embedded".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn an_explicit_limit_cuts_the_text_before_it_is_sent() {
    let mut actions = add_article(limited(64), EMBEDDING_CAPTURE, Some(7));
    actions.push(model_saw(&["abcdefg"], &[]).into());
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.input_limit")]
fn an_accented_chunk_reaches_the_model_whole() {
    let (inputs, rows) = chunks_of(ACCENTED, 100);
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
            doc_map: Some(json!({ "body": ACCENTED })),
            ..Default::default()
        }
        .into(),
        vectors_written(None),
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
            common: Common {
                unordered: vec![format!("/data/{CHUNKS}")],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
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
        vectors_written(None),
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
        vectors_written(None),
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

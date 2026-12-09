//! Shared helpers for searching an article's passages with BM25: the `@fulltext`
//! a chunked field is given indexes the chunks' `text`.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use serde_json::{json, Value};

use super::embed_support::paragraph;
use super::support::{on, CHUNKS};

/// `Article` with its body chunked and the chunks' `text` full-text indexed.
pub fn indexed_schema() -> Text {
    schema_with("", "")
}

/// [`indexed_schema`] with `index` as the `@fulltext` arguments and `types`
/// after `Article`.
pub fn schema_with(index: &str, types: &str) -> Text {
    policy_schema(None, index, types)
}

/// [`schema_with`], with `Article` governed by the policy named by `policy`.
pub fn policy_schema(policy: Option<&str>, index: &str, types: &str) -> Text {
    let directive = match policy {
        Some(capture) => Text::concat([
            Text::from(r#"@policy(id: ""#),
            Text::reference(capture),
            Text::from(r#"", resource: "users") "#),
        ]),
        None => Text::from(""),
    };
    Text::concat([
        Text::from("type Article "),
        directive,
        Text::from(format!(
            r#"{{
                title: String
                body: String @chunk(maxChars: 64) @fulltext{index}
            }}
            {types}"#
        )),
    ])
}

pub fn add_indexed_collection(sdl: Text, node: Option<&str>) -> Actions {
    AddCollection {
        sdl,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// Adds an article titled `title` with a paragraph per topic, as `identity`.
pub fn add_article_about(title: &str, topics: &[&str], identity: Option<u64>) -> Actions {
    add_article_about_on(title, topics, identity, None)
}

pub fn add_article_about_on(
    title: &str,
    topics: &[&str],
    identity: Option<u64>,
    node: Option<&str>,
) -> Actions {
    let body: String = topics
        .iter()
        .enumerate()
        .map(|(i, topic)| paragraph(i, topic, i + 1 == topics.len()))
        .collect();
    let mut common = on(node);
    common.identity_seed = identity;
    AddDoc {
        collection: "Article".into(),
        doc_map: Some(json!({ "title": title, "body": body })),
        common,
        ..Default::default()
    }
    .into()
}

/// The chunks of `Article__body_chunk`, each with its BM25 score for `term`,
/// under `arguments`.
pub fn passages_matching(arguments: &str, term: &str, expected: Value) -> Actions {
    passages_matching_as(arguments, term, expected, None, None)
}

/// [`passages_matching`] on `node`.
pub fn passages_matching_on(
    arguments: &str,
    term: &str,
    expected: Value,
    node: Option<&str>,
) -> Actions {
    passages_matching_as(arguments, term, expected, None, node)
}

/// [`passages_matching`] as `identity`.
pub fn passages_matching_as(
    arguments: &str,
    term: &str,
    expected: Value,
    identity: Option<u64>,
    node: Option<&str>,
) -> Actions {
    let mut common = unordered_chunks();
    common.identity_seed = identity;
    common.node = node.map(str::to_owned);
    let arguments = match arguments.is_empty() {
        true => String::new(),
        false => format!("({arguments})"),
    };
    Request {
        request: format!(
            r#"query {{ {CHUNKS}{arguments} {{
                text
                score: BM25(query: "{term}", fields: ["text"])
            }} }}"#
        )
        .into(),
        expected_data: json!({ CHUNKS: expected }),
        common,
        ..Default::default()
    }
    .into()
}

/// The chunk of paragraph `i` about `topic`, scoring above zero.
pub fn scoring(i: usize, topic: &str, last: bool) -> Value {
    json!({ "text": paragraph(i, topic, last), "score": m::positive() })
}

/// The chunk of paragraph `i` about `topic`, which does not score.
pub fn not_scoring(i: usize, topic: &str, last: bool) -> Value {
    json!({ "text": paragraph(i, topic, last), "score": 0.0 })
}

/// Adds an article with `body`, naming its docID `capture`.
pub fn add_article_captured(body: &str, capture: &str) -> Actions {
    add_article_captured_on(body, capture, None)
}

/// [`add_article_captured`] on `node`.
pub fn add_article_captured_on(body: &str, capture: &str, node: Option<&str>) -> Actions {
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

/// `Common` that shows the rows of `Article__body_chunk` in any order.
pub fn unordered_chunks() -> Common {
    Common {
        unordered_documents: vec![format!("/data/{CHUNKS}")],
        ..Default::default()
    }
}

/// The `FullTextIndexes` entry a `@fulltext` over the chunks' `text` lists.
pub fn fulltext(k1: f64, b: f64, language: &str) -> Value {
    m::object(json!({
        "Description": m::object(json!({
            "Name": "__fulltext__:text",
            "Kind": 2,
            "KindDescription": m::object(json!({
                "FieldName": "text",
                "Language": language,
                "K1": k1,
                "B": b,
            })),
            "Fields": m::unordered(json!([
                m::object(json!({ "Name": "text", "Descending": false })),
            ])),
            "Unique": false,
        })),
        "Execution": m::object(json!({ "Status": 3, "Action": 0 })),
    }))
}

/// The chunk collection's indexes: `fulltext` and the `_sourceID` one.
pub fn chunk_indexes(fulltext: Value) -> Value {
    indexes_with_fulltext(CHUNKS, fulltext)
}

/// The indexes of chunk collection `collection`: `fulltext` and its `_sourceID` one.
pub fn indexes_with_fulltext(collection: &str, fulltext: Value) -> Value {
    json!(m::unordered(json!([
        fulltext,
        m::object(json!({
            "Description": m::object(json!({
                "Name": format!("{collection}__sourceID_ASC"),
                "Kind": 0,
            })),
            "Execution": m::object(json!({ "Status": 3, "Action": 0 })),
        })),
    ])))
}

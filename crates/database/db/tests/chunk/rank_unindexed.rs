//! A ranking scores the chunks a vector index holds no entry for, as an
//! exhaustive ranking does (`defra.chunk.rank.unindexed`).

use std::collections::BTreeMap;

use schema::{DistanceMetric, VectorAlgorithm};
use serde_json::Value;

use super::embedding::{embedded, run, started, Runner};
use crate::common::http::HttpServer;

/// The collection a chunked `body` splits into.
const CHUNKS: &str = "Article__body_chunk";

/// Each article and its paragraphs' vectors. COSINE indexes no `[0, 0]` and no
/// `[1e-16, 0]`, though both score.
const ARTICLES: [(&str, &[&str]); 7] = [
    ("near", &["1, 0"]),
    ("away", &["-1, 0"]),
    ("zero", &["0, 0"]),
    ("tiny", &["1e-16, 0"]),
    ("away and zero", &["-1, 0", "0, 0"]),
    ("away and tiny", &["-1, 0", "1e-16, 0"]),
    ("empty", &[]),
];

/// Every algorithm, as its options name it, with the subquantizers two dimensions allow.
const ALGORITHMS: [(VectorAlgorithm, &str, &str); 6] = [
    (VectorAlgorithm::Flat, "flat", ""),
    (VectorAlgorithm::Hnsw, "hnsw", ""),
    (VectorAlgorithm::Ssg, "ssg", ""),
    (VectorAlgorithm::IvfFlat, "ivfflat", ""),
    (VectorAlgorithm::IvfPq, "ivfpq", ", m: 2"),
    (VectorAlgorithm::DiskAnn, "diskann", ", m: 2"),
];

/// A model that answers the vector a paragraph's text spells out.
fn provider() -> HttpServer {
    HttpServer::start(&["/embeddings"], |request| {
        let inputs: Vec<String> = match &request.body["input"] {
            Value::String(text) => vec![text.clone()],
            other => serde_json::from_value(other.clone()).unwrap(),
        };
        let data: Vec<Value> = inputs
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let spelled = text.split(['(', ')']).nth(1).unwrap();
                let vector: Value = serde_json::from_str(&format!("[{spelled}]")).unwrap();
                serde_json::json!({ "index": index, "embedding": vector })
            })
            .collect();
        serde_json::json!({ "data": data })
    })
}

fn sdl(provider: &HttpServer, vector: &str) -> String {
    format!(
        r#"type Article {{
            title: String
            body: String @chunk(maxChars: 64)
            body_v: [Float32!]
                @embedding(fields: ["body"], provider: "openai", model: "test-model", url: "{}")
                @index(vector: {{dimensions: 2, {vector}}})
        }}"#,
        provider.url()
    )
}

async fn library(provider: &HttpServer, vector: &str) -> Runner {
    let (db, runner, task) = started(&sdl(provider, vector)).await;
    for (title, vectors) in ARTICLES {
        let body: Vec<String> = vectors
            .iter()
            .map(|vector| format!("A paragraph of its own, whose vector is ({vector})."))
            .collect();
        let body = match body.is_empty() {
            true => String::new(),
            false => format!(r#", body: "{}""#, body.join("\\n\\n")),
        };
        run(
            &runner,
            &format!(
                r#"mutation {{ add_Article(input: {{title: "{title}"{body}}}) {{ _docID }} }}"#
            ),
        )
        .await;
    }
    // The rankings read vectors, so every chunk needs its own first.
    embedded(&db, CHUNKS).await;
    task.abort();
    runner
}

async fn ranked(runner: &Runner, arguments: &str) -> BTreeMap<String, Option<f64>> {
    let data = run(
        runner,
        &format!(
            "query {{ Article(order: {{_alias: {{sim: DESC}}}}{arguments}) {{
                title
                sim: SIMILARITY(body_v: {{vector: [1, 0]}})
            }} }}"
        ),
    )
    .await;
    data["Article"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["title"].as_str().unwrap().into(), row["sim"].as_f64()))
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.chunk.rank.unindexed")]
fn a_search_that_gave_up_scores_every_article_as_an_exhaustive_ranking_does() {
    // Owed work and its waits need a pool worker.
    let done = workers::spawn(
        Some(crate::common::worker_io::pool()),
        "test",
        move || async move {
            let provider = provider();
            for (algorithm, name, options) in ALGORITHMS {
                for metric in DistanceMetric::ALL {
                    if !algorithm.supports_metric(*metric) {
                        continue;
                    }
                    let vector = format!("{name}: {{metric: {}{options}}}", metric.as_str());
                    let runner = library(&provider, &vector).await;
                    let exhaustive = ranked(&runner, "").await;
                    assert_eq!(exhaustive["empty"], None, "{vector}");
                    assert_eq!(ranked(&runner, ", limit: 50").await, exhaustive, "{vector}");
                }
            }
        },
    )
    .unwrap();
    workers::block_on(done).unwrap().unwrap();
}

/// The first `scanNode` of an explain answer.
fn scan_node(plan: &Value) -> Option<&Value> {
    match plan {
        Value::Object(fields) => fields
            .get("scanNode")
            .or_else(|| fields.values().find_map(scan_node)),
        Value::Array(nodes) => nodes.iter().find_map(scan_node),
        _ => None,
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.rank.ran_out")]
fn one_index_read_confirms_the_chunks_of_any_number_of_articles() {
    const COUNT: usize = 300;
    // Owed work and its waits need a pool worker.
    let done = workers::spawn(
        Some(crate::common::worker_io::pool()),
        "test",
        move || async move {
            let provider = provider();
            let (db, runner, task) = started(&sdl(&provider, "flat: {metric: COSINE}")).await;
            let articles: Vec<String> = (1..=COUNT)
                .map(|n| format!(r#"{{title: "{n}", body: "A paragraph of its own: (1, {n})."}}"#))
                .collect();
            run(
                &runner,
                &format!(
                    "mutation {{ add_Article(input: [{}]) {{ _docID }} }}",
                    articles.join(", ")
                ),
            )
            .await;
            // The chunks' vectors come from owed work, not from the write.
            embedded(&db, CHUNKS).await;
            let plan = run(
            &runner,
            "query @explain(type: execute) { Article(order: {_alias: {sim: DESC}}, limit: 400) {
                title
                sim: SIMILARITY(body_v: {vector: [1, 0]})
            } }",
        )
        .await;
            let scan = scan_node(&plan).unwrap();
            // Each chunk once, its article, and the scan of every article.
            assert_eq!(scan["docFetches"], 3 * COUNT, "{scan}");
            // The vector index, and the chunks' own index once.
            assert_eq!(scan["indexFetches"], 2, "{scan}");
            task.abort();
        },
    )
    .unwrap();
    workers::block_on(done).unwrap().unwrap();
}

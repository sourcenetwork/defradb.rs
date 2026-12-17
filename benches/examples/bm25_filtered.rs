//! Filtered BM25 cost across corpus sizes (#4335).
//!
//! ```text
//! cargo run -p benches --example bm25_filtered -- 10000 100000
//! ```
//!
//! Seeds `Memory` documents (`memory` full-text, `user_id` indexed), 200 per
//! user, and times the issue's query: BM25 over all memories, filtered to one
//! user and paged to ten. The filtered set stays at 200 documents while the
//! corpus grows, so a cost that grows with the arguments is a cost that grows
//! with the collection.
//!
//! Prints p50/p95 over the iterations plus the plan's executed node counters,
//! so the number can be read against the work the query did.

use std::sync::Arc;
use std::time::Instant;

use db::DB;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use storage::RegolithStore;

/// The issue's schema, minus the vector field.
const SDL: &str = r#"type Memory {
    memory: String @fulltext(language: "english")
    hash: String
    user_id: String @index
    created_at: String
}"#;

const PER_USER: usize = 200;
const WORDS_PER_DOC: usize = 60;
/// A vocabulary of this size puts each word in about `WORDS_PER_DOC / VOCAB`
/// of the documents, the density of prose content words.
const VOCAB: usize = 600;
const QUERY_WORDS: [usize; 3] = [7, 111, 409];

/// Deterministic word sequence, so every size sees the same text shape.
fn word_at(index: usize) -> String {
    format!(
        "w{:04}",
        ((index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 33) % VOCAB as u64
    )
}

fn doc_text(seq: usize) -> String {
    let mut text = String::with_capacity(WORDS_PER_DOC * 6);
    for word in 0..WORDS_PER_DOC {
        if word > 0 {
            text.push(' ');
        }
        text.push_str(&word_at(seq.wrapping_mul(WORDS_PER_DOC).wrapping_add(word)));
    }
    text
}

fn query(user: usize) -> String {
    let terms: Vec<String> = QUERY_WORDS.iter().map(|word| word_at(*word)).collect();
    format!(
        r#"query {{ Memory(filter: {{user_id: {{_eq: "user-{user}"}}}}, order: {{_alias: {{score: DESC}}}}, limit: 10) {{
            _docID
            user_id
            score: BM25(query: "{}", fields: ["memory"])
        }} }}"#,
        terms.join(" ")
    )
}

async fn seed(count: usize) -> impl QueryExecutor {
    let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
    let db = Arc::new(DB::open_from_arc(store).await.expect("a database"));
    let version = db
        .add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .expect("the collection to register")
        .remove(0);

    let mutator = Arc::new(db::write::autocommit::AutoCommitMutator::new(db.clone()));
    for seq in 0..count {
        let mut doc = Document::new(version.clone());
        doc.set("memory", NormalValue::String(doc_text(seq)))
            .unwrap();
        doc.set("hash", NormalValue::String(format!("hash-{seq}")))
            .unwrap();
        doc.set(
            "user_id",
            NormalValue::String(format!("user-{}", seq / PER_USER)),
        )
        .unwrap();
        doc.set("created_at", NormalValue::String(format!("{seq}")))
            .unwrap();
        mutator
            .create("Memory", doc)
            .await
            .expect("the seed create to succeed");
    }

    let fetcher = db::LensedAutoCommitFetcher::new(db.clone());
    QueryRunner::new(fetcher, vec![version])
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() as f64 - 1.0) * fraction).round() as usize;
    sorted[index]
}

async fn measure(runner: &impl QueryExecutor, request: &str, warmup: usize, iterations: usize) {
    for _ in 0..warmup {
        let response = runner.execute(QueryRequest::new(request)).await;
        assert!(
            response.errors.is_empty(),
            "warmup failed: {:?}",
            response.errors
        );
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let started = Instant::now();
        let response = runner.execute(QueryRequest::new(request)).await;
        let elapsed = started.elapsed();
        assert!(
            response.errors.is_empty(),
            "query failed: {:?}",
            response.errors
        );
        samples.push(elapsed.as_secs_f64() * 1000.0);
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "  p50={:.2}ms p95={:.2}ms max={:.2}ms",
        percentile(&samples, 0.50),
        percentile(&samples, 0.95),
        samples[samples.len() - 1]
    );
}

fn main() {
    workers::block_on(run()).expect("the worker pool to run the benchmark");
}

async fn run() {
    let sizes: Vec<usize> = std::env::args()
        .skip(1)
        .map(|arg| arg.parse().expect("a corpus size"))
        .collect();
    let sizes = if sizes.is_empty() {
        vec![10_000, 100_000]
    } else {
        sizes
    };

    let words: Vec<String> = QUERY_WORDS.iter().map(|word| word_at(*word)).collect();
    println!("query terms: {}", words.join(" "));

    for count in sizes {
        let seed_started = Instant::now();
        let runner = seed(count).await;
        println!(
            "corpus={count} users={} seed={:.1}s",
            count.div_ceil(PER_USER),
            seed_started.elapsed().as_secs_f64()
        );
        // User 42 when the corpus has one; a smaller corpus has fewer users,
        // and a query for a user that does not exist would time an empty set.
        let user = 42.min(count.saturating_sub(1) / PER_USER);
        println!("  querying user-{user}");
        measure(&runner, &query(user), 10, 50).await;

        let explained = format!(
            "query @explain(type: execute) {}",
            query(user).trim_start_matches("query ")
        );
        let explain = runner.execute(QueryRequest::new(&explained)).await;
        assert!(explain.errors.is_empty(), "explain: {:?}", explain.errors);
        if let Some(data) = explain.data {
            println!(
                "  execute: {}",
                serde_json::to_string(&data).expect("explain JSON")
            );
        }
    }
}

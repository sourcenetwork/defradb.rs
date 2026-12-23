//! One-row updates by filter on an embedded node, as the collection grows.
//!
//! `cargo bench -p benches --bench update_filter`
//! fills one collection whose `objectId` has an index and one whose does
//! not, each with 1, 1000 and 10000 documents of a kilobyte, on a fresh
//! in-memory node per size. It then updates the middle document 41 times
//! through `filter: {objectId: {_eq: ...}}` on each collection, and through
//! its `_docID` on the indexed one. The indexed update should cost what the
//! update by ID costs at every size; the unindexed one reads the collection.
//! Override with DEFRA_UPDATE_FILTER_BENCH_DOCS (comma-separated) and
//! DEFRA_UPDATE_FILTER_BENCH_REPETITIONS. One JSON line per size on stdout.

use std::time::{Duration, Instant};

use defra_node::Node;
use defra_perf::emit::{Family, Group, Row, Trust};
use defra_perf::measure::{median, min_max};

mod common;

const PAYLOAD_BYTES: usize = 1024;
const BATCH: usize = 500;

fn counts(name: &str, default: &str) -> Vec<usize> {
    std::env::var(name)
        .unwrap_or_else(|_| default.into())
        .split(',')
        .map(|value| value.parse().expect(name))
        .collect()
}

async fn execute(node: &Node, request: &str) -> serde_json::Value {
    let response = node.execute(request).await;
    assert!(!response.has_errors(), "{request}: {:?}", response.errors);
    response.data.expect("a response without errors has data")
}

/// Fill `collection` with `docs` documents `o00000`, `o00001`, ...
async fn fill(node: &Node, collection: &str, docs: usize) {
    let payload = "x".repeat(PAYLOAD_BYTES);
    for start in (0..docs).step_by(BATCH) {
        let inputs: Vec<String> = (start..(start + BATCH).min(docs))
            .map(|i| format!(r#"{{objectId: "o{i:05}", n: 0, payload: "{payload}"}}"#))
            .collect();
        execute(
            node,
            &format!(
                "mutation {{ add_{collection}(input: [{}]) {{ _docID }} }}",
                inputs.join(", ")
            ),
        )
        .await;
    }
}

/// How long `request` takes, checking it updated one document.
async fn timed(node: &Node, collection: &str, request: &str) -> Duration {
    let start = Instant::now();
    let data = execute(node, request).await;
    let elapsed = start.elapsed();
    let updated = data[format!("update_{collection}")]
        .as_array()
        .map_or(0, Vec::len);
    assert_eq!(updated, 1, "{request} updated {updated} documents");
    elapsed
}

fn main() {
    let sizes = counts("DEFRA_UPDATE_FILTER_BENCH_DOCS", "1,1000,10000");
    let repetitions = counts("DEFRA_UPDATE_FILTER_BENCH_REPETITIONS", "41")[0];
    let mut groups = [
        Group::lower_better("indexed filter", "ms"),
        Group::lower_better("unindexed filter", "ms"),
        Group::lower_better("by _docID", "ms"),
    ]
    .map(|group| group.over("documents in the collection"));
    workers::block_on(async {
        for &docs in &sizes {
            let node = Node::builder().build().await.unwrap();
            node.add_collection("type Indexed { objectId: String @index n: Int payload: String }")
                .await
                .unwrap();
            node.add_collection("type Plain { objectId: String n: Int payload: String }")
                .await
                .unwrap();
            fill(&node, "Indexed", docs).await;
            fill(&node, "Plain", docs).await;
            let target = format!("o{:05}", docs / 2);
            let found = execute(
                &node,
                &format!(r#"{{ Indexed(filter: {{objectId: {{_eq: "{target}"}}}}) {{ _docID }} }}"#),
            )
            .await;
            let doc_id = found["Indexed"][0]["_docID"]
                .as_str()
                .expect("the target document")
                .to_owned();

            let mut samples: [Vec<f64>; 3] = Default::default();
            // Every sample changes the stored value: an update that changes
            // nothing skips the write. The filter updates write `n` over the
            // filled `0`, and the by-ID one follows the indexed one on the
            // same document, so it writes `-n`.
            for n in 1..=repetitions {
                let by_id = -(n as i64);
                let requests = [
                    ("Indexed", format!(r#"mutation {{ update_Indexed(filter: {{objectId: {{_eq: "{target}"}}}}, input: {{n: {n}}}) {{ _docID }} }}"#)),
                    ("Plain", format!(r#"mutation {{ update_Plain(filter: {{objectId: {{_eq: "{target}"}}}}, input: {{n: {n}}}) {{ _docID }} }}"#)),
                    ("Indexed", format!(r#"mutation {{ update_Indexed(docID: "{doc_id}", input: {{n: {by_id}}}) {{ _docID }} }}"#)),
                ];
                for (values, (collection, request)) in samples.iter_mut().zip(&requests) {
                    let elapsed = timed(&node, collection, request).await;
                    values.push(elapsed.as_secs_f64() * 1000.0);
                }
            }
            let mut medians = [0.0; 3];
            for ((group, mut values), median_ms) in
                groups.iter_mut().zip(samples).zip(medians.iter_mut())
            {
                let (lo, hi) = min_max(&values);
                *median_ms = median(&mut values);
                group.rows.push(
                    Row::new(docs.to_string(), *median_ms)
                        .range(lo, hi)
                        .at(docs as f64),
                );
            }
            println!(
                "{}",
                serde_json::json!({
                    "update_filter": {
                        "docs": docs,
                        "indexed_filter_p50_ms": medians[0],
                        "unindexed_filter_p50_ms": medians[1],
                        "by_doc_id_p50_ms": medians[2],
                    }
                })
            );
            node.shutdown().await.unwrap();
        }
    })
    .unwrap();
    let mut family = Family::new(
        "One-row updates by filter",
        format!("An embedded in-memory node; the middle document of a collection of 1 KiB documents is updated through an `_eq` filter on an indexed field, on an unindexed field, and by `_docID`; median of {repetitions} updates per size."),
    )
    .trust(Trust::Clean);
    for group in groups {
        family = family.group(group);
    }
    family.emit("update_filter");
}

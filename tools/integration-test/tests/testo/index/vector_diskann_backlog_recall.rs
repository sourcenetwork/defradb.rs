//! A DiskANN index answers the nearest documents of the whole collection
//! while a pending backlog of writes waits for the merge (#4334).
//!
//! A load trains once, on the write that crosses DiskANN's threshold, and
//! every insert after it waits for the background sweep. A search must keep
//! ranking the graph's nearest documents beside that backlog: they share the
//! index, and most of a young load's documents are in the backlog.
//!
//! Recall is checked where a user hits it, through the GraphQL similarity
//! query: the index's top ten for a probe at each cluster centre must be the
//! collection's true top ten, computed here by an exact cosine scan over the
//! vectors the test loaded.

use integration_test::actions::{AddCollection, NewNode, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const DIMENSIONS: usize = 4;
/// Members per cluster, and the centre they are drawn around.
const CLUSTERS: usize = 10;
const PER_CLUSTER: usize = 300;
/// Three times DiskANN's 1024-vector training threshold, so training fires on
/// the 1024th document and the other 1976 wait for a merge: the backlog
/// outnumbers the graph, as it does part way through a load.
const DOCUMENTS: usize = CLUSTERS * PER_CLUSTER;
const K: usize = 10;

/// Go carries HNSW only, so its HTTP client cannot build a DiskANN index. The
/// clients that can each receive one request per batch, under the CLI's
/// argument limit.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// Documents per create request: the CLI passes the query as one argument, so
/// this keeps a batch's mutation far below `MAX_ARG_STRLEN`.
const BATCH: usize = 200;

/// SplitMix64, so every machine and every release sees the same corpus.
struct Corpus(u64);

impl Corpus {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[-1, 1)`, as the vector fixtures use.
    fn component(&mut self) -> f64 {
        let unit = (self.next() >> 40) as f64 / (1u64 << 24) as f64;
        unit * 2.0 - 1.0
    }

    fn gaussian(&mut self) -> f64 {
        let unit = |x: u64| (x >> 11) as f64 / (1u64 << 53) as f64;
        let u1 = unit(self.next()).max(f64::MIN_POSITIVE);
        let u2 = unit(self.next());
        (-2.0 * u1.ln()).sqrt() * (core::f64::consts::TAU * u2).cos()
    }

    fn vector(&mut self) -> Vec<f64> {
        (0..DIMENSIONS).map(|_| self.component()).collect()
    }
}

/// Every document's vector, and one probe per cluster centre, each rounded to
/// `f32` as `[Float32!]` stores it, so the exact ranking here compares the
/// values the index does.
fn corpus() -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let mut corpus = Corpus(0x4318_0006);
    let centres: Vec<Vec<f64>> = (0..CLUSTERS).map(|_| corpus.vector()).collect();
    let to_f32 = |vector: Vec<f64>| vector.into_iter().map(|x| f64::from(x as f32)).collect();
    let vectors = (0..DOCUMENTS)
        .map(|i| {
            let centre = &centres[i % CLUSTERS];
            to_f32(
                (0..DIMENSIONS)
                    .map(|d| centre[d] + corpus.gaussian() * 0.25)
                    .collect(),
            )
        })
        .collect();
    (vectors, centres.into_iter().map(to_f32).collect())
}

/// The document titles nearest `probe`, nearest first.
fn nearest(vectors: &[Vec<f64>], probe: &[f64]) -> Vec<(String, Vec<f64>)> {
    let mut ranked: Vec<(f64, usize)> = vectors
        .iter()
        .enumerate()
        .map(|(i, vector)| {
            let (mut dot, mut na, mut nb) = (0.0, 0.0, 0.0);
            for (x, y) in probe.iter().zip(vector) {
                dot += x * y;
                na += x * x;
                nb += y * y;
            }
            (1.0 - dot / (na.sqrt() * nb.sqrt()), i)
        })
        .collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked
        .into_iter()
        .take(K)
        .map(|(_, i)| (format!("d{i}"), vectors[i].clone()))
        .collect()
}

/// The mutation's input list: `{title: "d0", embedding: [..]}`, GraphQL's own
/// object syntax rather than JSON's.
fn loaded(first: usize, vectors: &[Vec<f64>]) -> String {
    let docs = vectors
        .iter()
        .enumerate()
        .map(|(i, vector)| {
            let title = format!("d{}", first + i);
            let vector = vector
                .iter()
                .map(|x| x.to_string())
                .collect::<Vec<String>>()
                .join(", ");
            format!("{{title: \"{title}\", embedding: [{vector}]}}")
        })
        .collect::<Vec<String>>()
        .join(", ");
    format!("[{docs}]")
}

fn no_warning() -> Value {
    m::any_of(json!([null, {}]))
}

fn similarity_query(probe: &[f64]) -> String {
    let vector = probe
        .iter()
        .map(|x| x.to_string())
        .collect::<Vec<String>>()
        .join(", ");
    format!(
        r#"query {{
            Item(order: {{_alias: {{sim: DESC}}}}, limit: {K}) {{
                title
                sim: SIMILARITY(embedding: {{vector: [{vector}]}})
            }}
        }}"#
    )
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.backlog-recall")]
fn a_diskann_index_ranks_its_nearest_documents_beside_a_pending_backlog() {
    let (vectors, probes) = corpus();
    let mut actions = vec![
        NewNode {
            // Keep the backlog pending from the load through the last probe:
            // the periodic vector sweep is the only thing that merges it.
            vector_index_sweep_ms: Some(0),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: format!(
                "type Item {{ title: String embedding: [Float32!] @index(vector: {{dimensions: {DIMENSIONS}, diskann: {{metric: COSINE}}}}) }}"
            )
            .into(),
            ..Default::default()
        }
        .into(),
    ];
    for (batch, chunk) in vectors.chunks(BATCH).enumerate() {
        let first = batch * BATCH;
        actions.push(
            Request {
                request: format!(
                    "mutation {{ add_Item(input: {}) {{ title }} }}",
                    loaded(first, chunk)
                )
                .into(),
                expected_data: json!({ "add_Item": chunk.iter().enumerate().map(|(i, _)| json!({ "title": format!("d{}", first + i) })).collect::<Vec<Value>>() }),
                ..Default::default()
            }
            .into(),
        );
    }
    // The probes only test the backlog while it is still pending: the node's
    // vector sweep is disabled, so nothing merges the pending inserts. An
    // execute explain counts the pending log entries the search scanned from
    // the store, so the first probe must read at least the 1976 pending
    // documents, which a merged index would not.
    let first_vector = probes[0]
        .iter()
        .map(|x| x.to_string())
        .collect::<Vec<String>>()
        .join(", ");
    actions.push(
        Request {
            request: format!(
                "query @explain(type: execute) {{ Item(order: {{_alias: {{sim: DESC}}}}, limit: {K}) {{ title sim: SIMILARITY(embedding: {{vector: [{first_vector}]}}) }} }}"
            )
            .into(),
            expected_data: json!(m::explain_scan(json!({
                "indexFetches": m::at_least((DOCUMENTS - 1024) as u64),
            }))),
            expected_extensions: no_warning(),
            ..Default::default()
        }
        .into(),
    );
    for probe in &probes {
        let probe_json = json!(probe);
        let expected: Vec<Value> = nearest(&vectors, probe)
            .into_iter()
            .map(|(title, document)| {
                json!({
                    "title": title,
                    "sim": m::similarity_score("COSINE", json!(document), probe_json.clone()),
                })
            })
            .collect();
        actions.push(
            Request {
                request: similarity_query(probe).into(),
                expected_data: json!({ "Item": expected }),
                expected_extensions: no_warning(),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

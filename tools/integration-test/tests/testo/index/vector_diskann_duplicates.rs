//! A DiskANN index finds every copy of a repeated vector
//! (`defra.index.vector.diskann.duplicates`).

use integration_test::actions::{Actions, AddCollection, MergeVectorIndexes, NewNode, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::prelude::*;

type Action = ActionInstance<Actions>;

/// Go v1.2.0 has no `diskann` index argument, so the go-http client is left out.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const DIMENSIONS: usize = 16;
const CLUSTERS: usize = 12;
/// Distinct vectors, each stored `COPIES` times: more than the 256 PQ encodes
/// exactly, and more than the 1,024 the index needs before it builds its graph.
const UNIQUE: usize = 300;
const COPIES: usize = 5;
/// Every `PROBE`th distinct vector is searched for.
const PROBE: usize = 4;

/// SplitMix64: the same vectors on every machine and release.
struct Stream(u64);

impl Stream {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[-1, 1)`, in thousandths so the JSON is exact.
    fn component(&mut self) -> f64 {
        ((self.next() >> 40) % 2_000) as f64 / 1_000.0 - 1.0
    }
}

/// `count` vectors scattered around a few centers, the shape of an embedding
/// corpus.
fn clustered(count: usize) -> Vec<Vec<f64>> {
    let mut stream = Stream(0x0D00_B1E5);
    let centers = centers(&mut stream);
    scattered(&centers, &mut stream, count)
}

fn centers(stream: &mut Stream) -> Vec<Vec<f64>> {
    (0..CLUSTERS)
        .map(|_| (0..DIMENSIONS).map(|_| stream.component()).collect())
        .collect()
}

fn scattered(centers: &[Vec<f64>], stream: &mut Stream, count: usize) -> Vec<Vec<f64>> {
    (0..count)
        .map(|u| {
            centers[u % CLUSTERS]
                .iter()
                .map(|c| ((c + stream.component() * 0.3) * 1_000.0).round() / 1_000.0)
                .collect()
        })
        .collect()
}

fn vectors() -> Vec<Vec<f64>> {
    clustered(UNIQUE)
}

fn name(unique: usize, copy: usize) -> String {
    format!("v{unique}c{copy}")
}

fn populate(vectors: &[Vec<f64>]) -> Action {
    let documents: Vec<String> = vectors
        .iter()
        .enumerate()
        .flat_map(|(u, vector)| {
            (0..COPIES).map(move |c| format!("{{name: \"{}\", vec: {vector:?}}}", name(u, c)))
        })
        .collect();
    let added: Vec<Value> = (0..UNIQUE)
        .flat_map(|u| (0..COPIES).map(move |c| json!({ "name": name(u, c) })))
        .collect();
    Request {
        request: format!(
            "mutation {{ add_Note(input: [{}]) {{ name }} }}",
            documents.join(", ")
        )
        .into(),
        expected_data: json!({ "add_Note": added }),
        ..Default::default()
    }
    .into()
}

/// The `COPIES` nearest notes to `vector`.
fn nearest(unique: usize, vector: &[f64]) -> Action {
    Request {
        request: format!(
            "query {{ Note(order: {{_alias: {{sim: DESC}}}}, limit: {COPIES}) {{ name
                sim: SIMILARITY(vec: {{vector: {vector:?}}}) }} }}"
        )
        .into(),
        expected_data: json!({
            "Note": m::unordered(json!((0..COPIES)
                .map(|c| json!({ "name": name(unique, c), "sim": m::similarity_score("COSINE", json!(vector), json!(vector)) }))
                .collect::<Vec<_>>()))
        }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn a_search_finds_every_copy_of_a_repeated_vector() {
    let vectors = vectors();
    let mut actions: Vec<Action> = vec![
        AddCollection {
            sdl: format!(
                "type Note {{ name: String vec: [Float32!] @index(vector: {{
                    dimensions: {DIMENSIONS},
                    diskann: {{metric: COSINE, R: 24, lBuild: 64, lSearch: 64, m: 8}}
                }}) }}"
            )
            .into(),
            ..Default::default()
        }
        .into(),
        populate(&vectors),
    ];
    actions.extend(
        vectors
            .iter()
            .enumerate()
            .step_by(PROBE)
            .map(|(u, vector)| nearest(u, vector)),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

const SDL: &str = "type Note { name: String vec: [Float32!] @index(vector: {\
    dimensions: 16, diskann: {metric: COSINE, R: 24, lBuild: 64, lSearch: 64, m: 8}}) }";

/// A node whose sweep is off, so a search reads the graph as the test's merge
/// left it.
fn no_sweep() -> Action {
    NewNode {
        vector_index_sweep_ms: Some(0),
        ..Default::default()
    }
    .into()
}

fn add_collection() -> Action {
    AddCollection {
        sdl: SDL.into(),
        ..Default::default()
    }
    .into()
}

/// One note per vector, named `{prefix}{n}`.
fn add_notes(prefix: &str, vectors: &[Vec<f64>]) -> Action {
    let documents: Vec<String> = vectors
        .iter()
        .enumerate()
        .map(|(n, vector)| format!("{{name: \"{prefix}{n}\", vec: {vector:?}}}"))
        .collect();
    let added: Vec<Value> = (0..vectors.len())
        .map(|n| json!({ "name": format!("{prefix}{n}") }))
        .collect();
    Request {
        request: format!(
            "mutation {{ add_Note(input: [{}]) {{ name }} }}",
            documents.join(", ")
        )
        .into(),
        expected_data: json!({ "add_Note": added }),
        ..Default::default()
    }
    .into()
}

/// The notes named `names`, the nearest `names.len()` to `vector`.
fn nearest_named(vector: &[f64], names: &[String]) -> Action {
    Request {
        request: format!(
            "query {{ Note(order: {{_alias: {{sim: DESC}}}}, limit: {}) {{ name
                sim: SIMILARITY(vec: {{vector: {vector:?}}}) }} }}",
            names.len()
        )
        .into(),
        expected_data: json!({
            "Note": m::unordered(json!(names
                .iter()
                .map(|name| json!({
                    "name": name,
                    "sim": m::similarity_score("COSINE", json!(vector), json!(vector))
                }))
                .collect::<Vec<_>>()))
        }),
        ..Default::default()
    }
    .into()
}

/// Sets the vector of the notes named `names`.
fn update_vector(names: &[String], vector: &[f64]) -> Action {
    let quoted: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
    Request {
        request: format!(
            "mutation {{ update_Note(filter: {{name: {{_in: [{}]}}}}, input: {{vec: {vector:?}}}) {{ name }} }}",
            quoted.join(", ")
        )
        .into(),
        expected_data: json!({
            "update_Note": m::unordered(json!(names
                .iter()
                .map(|name| json!({ "name": name }))
                .collect::<Vec<_>>()))
        }),
        ..Default::default()
    }
    .into()
}

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// After training inline and draining the pending log through the same merge
/// the background sweep runs, copy 0 of the first group is updated to a far
/// vector and merged: the remaining copies must stay reachable after the
/// group's base leaves.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn every_copy_is_reachable_after_a_lossy_update_and_merge() {
    let vectors = vectors();
    let mut actions: Vec<Action> = vec![
        no_sweep(),
        add_collection(),
        populate(&vectors),
        MergeVectorIndexes {}.into(),
        update_vector(&[name(0, 0)], &[1.0; DIMENSIONS]),
        MergeVectorIndexes {}.into(),
    ];
    actions.extend(
        vectors
            .iter()
            .enumerate()
            .step_by(PROBE)
            .map(|(u, vector)| {
                let copies: Vec<String> =
                    (usize::from(u == 0)..COPIES).map(|c| name(u, c)).collect();
                nearest_named(vector, &copies)
            }),
    );
    run(actions);
}

/// Copies of one fresh vector, as many as `R`, that arrive after the first
/// build.
const FRESH_COPIES: usize = 24;
/// The notes the first build holds: its training threshold.
const FIRST_BUILD: usize = 1_024;

/// A vector no clustered one repeats, from a stream of its own.
fn fresh() -> Vec<f64> {
    let mut stream = Stream(0x9911);
    (0..DIMENSIONS).map(|_| stream.component()).collect()
}

/// After the first build, `R` copies of one new vector arrive and the
/// background merge links them in a single slice. The merge links every
/// pending note before any back-edge lands, so the copies must be tied to one
/// another by then: every neighbour is owed all of them and keeps one.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn a_merged_group_of_r_copies_is_reachable_and_searchable() {
    let fresh = fresh();
    let copies: Vec<String> = (0..FRESH_COPIES).map(|n| format!("fresh{n}")).collect();
    run(vec![
        no_sweep(),
        add_collection(),
        add_notes("base", &clustered(FIRST_BUILD)),
        add_notes("fresh", &vec![fresh.clone(); FRESH_COPIES]),
        MergeVectorIndexes {}.into(),
        nearest_named(&fresh, &copies),
    ]);
}

/// Documents updated to the vector of a group of copies already merged into
/// the graph arrive with lower ids than the group's members. Each must be
/// linked to the group by its neighbours in id order, and every one of them
/// found, though the edges that point at a note written before its update hold
/// the vector it had.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn copies_that_arrive_by_update_join_the_group() {
    const EXISTING: usize = 20;
    const UPDATED: usize = 30;
    let fresh = fresh();
    let updated: Vec<String> = (0..UPDATED).map(|n| format!("base{n}")).collect();
    let group: Vec<String> = updated
        .iter()
        .cloned()
        .chain((0..EXISTING).map(|n| format!("fresh{n}")))
        .collect();
    run(vec![
        no_sweep(),
        add_collection(),
        add_notes("base", &clustered(FIRST_BUILD)),
        add_notes("fresh", &vec![fresh.clone(); EXISTING]),
        MergeVectorIndexes {}.into(),
        update_vector(&updated, &fresh),
        MergeVectorIndexes {}.into(),
        nearest_named(&fresh, &group),
    ]);
}

/// More copies than the slack limit (`R` plus its slack) of one vector.
const GROUP: usize = 34;

/// `GROUP` copies of the mean of a cluster corpus come first, so they hold the
/// medoid and with it the entry point of the 1,024-note first build; distinct
/// notes follow.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn a_search_finds_every_copy_of_a_group_past_the_slack_limit() {
    let distinct = clustered(1_100 - GROUP);
    let mean: Vec<f64> = (0..DIMENSIONS)
        .map(|d| {
            let sum: f64 = distinct.iter().map(|vector| vector[d]).sum();
            (sum / distinct.len() as f64 * 1_000.0).round() / 1_000.0
        })
        .collect();
    let notes: Vec<(String, &Vec<f64>)> = (0..GROUP)
        .map(|c| (format!("mean{c}"), &mean))
        .chain(
            distinct
                .iter()
                .enumerate()
                .map(|(u, vector)| (format!("distinct{u}"), vector)),
        )
        .collect();
    let documents: Vec<String> = notes
        .iter()
        .map(|(name, vector)| format!("{{name: \"{name}\", vec: {vector:?}}}"))
        .collect();
    let added: Vec<Value> = notes
        .iter()
        .map(|(name, _)| json!({ "name": name }))
        .collect();
    let actions: Vec<Action> = vec![
        AddCollection {
            sdl: SDL.into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!(
                "mutation {{ add_Note(input: [{}]) {{ name }} }}",
                documents.join(", ")
            )
            .into(),
            expected_data: json!({ "add_Note": added }),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!(
                "query {{ Note(order: {{_alias: {{sim: DESC}}}}, limit: {GROUP}) {{ name
                    sim: SIMILARITY(vec: {{vector: {mean:?}}}) }} }}"
            )
            .into(),
            expected_data: json!({
                "Note": m::unordered(json!((0..GROUP)
                    .map(|c| json!({
                        "name": format!("mean{c}"),
                        "sim": m::similarity_score("COSINE", json!(mean), json!(mean))
                    }))
                    .collect::<Vec<_>>()))
            }),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// Queries of the same shape as the stored vectors, from a stream of their own.
const QUERIES: usize = 20;
/// Distinct vectors the nearest notes of a query must hold.
const NEAREST: usize = 10;

fn queries() -> Vec<Vec<f64>> {
    let centers = centers(&mut Stream(0x0D00_B1E5));
    scattered(&centers, &mut Stream(0x0D15_CA11), QUERIES)
}

fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm = |v: &[f64]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
    dot / (norm(a) * norm(b))
}

/// The notes of the `NEAREST` distinct vectors nearest to `query`, which a
/// `limit` of `NEAREST * COPIES` returns.
fn nearest_distinct(vectors: &[Vec<f64>], query: &[f64]) -> Action {
    let mut ranked: Vec<usize> = (0..vectors.len()).collect();
    ranked.sort_by(|&a, &b| cosine(query, &vectors[b]).total_cmp(&cosine(query, &vectors[a])));
    let expected: Vec<Value> = ranked
        .iter()
        .take(NEAREST)
        .flat_map(|&u| {
            (0..COPIES).map(move |c| {
                json!({
                    "name": name(u, c),
                    "sim": m::similarity_score("COSINE", json!(query), json!(vectors[u])),
                })
            })
        })
        .collect();
    Request {
        request: format!(
            "query {{ Note(order: {{_alias: {{sim: DESC}}}}, limit: {}) {{ name
                sim: SIMILARITY(vec: {{vector: {query:?}}}) }} }}",
            NEAREST * COPIES
        )
        .into(),
        expected_data: json!({ "Note": m::unordered(json!(expected)) }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn the_nearest_vectors_are_not_crowded_out_by_their_copies() {
    let vectors = vectors();
    let mut actions: Vec<Action> = vec![
        AddCollection {
            sdl: SDL.into(),
            ..Default::default()
        }
        .into(),
        populate(&vectors),
    ];
    actions.extend(
        queries()
            .iter()
            .map(|query| nearest_distinct(&vectors, query)),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

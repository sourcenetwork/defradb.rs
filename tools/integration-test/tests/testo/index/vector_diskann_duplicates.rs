//! A DiskANN index finds every copy of a repeated vector
//! (`defra.index.vector.diskann.duplicates`).

use integration_test::actions::{Actions, AddCollection, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::prelude::ActionInstance;

type Action = ActionInstance<Actions>;

/// Go v1.2.0 has no `diskann` index argument, so the go-http client is left out.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const DIMENSIONS: usize = 16;
const CLUSTERS: usize = 12;
/// Distinct vectors, each stored `COPIES` times: more than the 1,024 the index
/// needs before it builds its graph.
const UNIQUE: usize = 240;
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

/// Vectors scattered around a few centers, the shape of an embedding corpus.
fn vectors() -> Vec<Vec<f64>> {
    let mut stream = Stream(0x0D00_B1E5);
    let centers: Vec<Vec<f64>> = (0..CLUSTERS)
        .map(|_| (0..DIMENSIONS).map(|_| stream.component()).collect())
        .collect();
    (0..UNIQUE)
        .map(|u| {
            centers[u % CLUSTERS]
                .iter()
                .map(|c| ((c + stream.component() * 0.3) * 1_000.0).round() / 1_000.0)
                .collect()
        })
        .collect()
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

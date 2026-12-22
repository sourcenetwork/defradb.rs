//! A DiskANN index finds every copy of a repeated vector
//! (`defra.index.vector.diskann.duplicates`).

use std::collections::VecDeque;
use std::sync::Arc;

use db::index::vector::engine::diskann::codec;
use db::index::vector::index::{VectorIndex, LIVE_EPOCH};
use db::index::vector::store::{KvNodeStore, VectorNodeStore};
use db::DB;
use defra_core::RequestContext;
use document::NormalValue;
use integration_test::actions::{Actions, AddCollection, Request};
use integration_test::m;
use integration_test::test_case::{State, TestCase};
use integration_test::ClientType;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use serde::Serialize;
use serde_json::{json, Value};
use storage::index::CollectionIndex;
use storage::RegolithStore;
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

#[derive(Clone, Debug, Serialize)]
struct ReachableAfterMerge;

impl testo::prelude::Action for ReachableAfterMerge {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(check_reachability_after_merge());
    }
}

/// The graph itself, after training inline and draining the pending log
/// through the same merge the background sweep runs. Also updates copy 0 of
/// the first group to a far vector, so the remaining copies must stay
/// reachable after the group's base leaves.
async fn check_reachability_after_merge() {
    let database = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let context = RequestContext::ambient();
    database.add_collection(&context, SDL).await.unwrap();
    let collection = database.get_collection("Note").unwrap().unwrap();
    let coll_id = collection.schema().resolved_root_id();
    let desc = collection.schema().indexes[0].clone();
    let index = VectorIndex::try_new(coll_id, desc.clone()).unwrap();
    let distinct: Vec<Vec<f32>> = vectors()
        .iter()
        .map(|vector| vector.iter().map(|&x| x as f32).collect())
        .collect();

    let txn = database.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        for (u, vector) in distinct.iter().enumerate() {
            for c in 0..COPIES {
                let id = (u * COPIES + c + 1) as u64;
                let values = [NormalValue::Float32Array(vector.clone())];
                index.save(&mut data, id, &values).await.unwrap();
            }
        }
    }
    txn.commit().await.unwrap();
    // Training built the first 1,024 nodes inline; the rest are pending.
    database.rebuild_due_vector_indexes().await.unwrap();

    let far = vec![1.0f32; DIMENSIONS];
    let txn = database.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        let values = [NormalValue::Float32Array(far)];
        index.save(&mut data, 1, &values).await.unwrap();
    }
    txn.commit().await.unwrap();
    database.rebuild_due_vector_indexes().await.unwrap();

    let txn = database.new_txn(true).await.unwrap();
    let reached = {
        let mut data = txn.datastore().unwrap();
        let store = KvNodeStore::new(&mut data, coll_id, desc.id, LIVE_EPOCH);
        let trained = store
            .get_aux(codec::TRAINED, b"")
            .await
            .unwrap()
            .expect("the index trained");
        let m = codec::decode_trained(&trained).unwrap().m as usize;
        let graph = store
            .get_aux(codec::GRAPH_STATE, b"")
            .await
            .unwrap()
            .expect("the graph state is written");
        let state = codec::decode_graph_state(&graph).unwrap();
        assert_eq!(state.live, (UNIQUE * COPIES) as u64, "every node is merged");
        let mut edges = RapidHashMap::new();
        store
            .iterate_aux(codec::GRAPH, b"", &mut |key, value| {
                let ids = codec::decode_record(value, m)?
                    .neighbors
                    .into_iter()
                    .map(|(id, _)| id.0)
                    .collect::<Vec<_>>();
                edges.insert(codec::graph_id(key)?.0, ids);
                Ok(())
            })
            .await
            .unwrap();
        let entry = state.entry.expect("the graph has an entry").0;
        let mut seen = RapidHashSet::new();
        seen.insert(entry);
        let mut queue = VecDeque::from([entry]);
        while let Some(id) = queue.pop_front() {
            for &next in edges.get(&id).into_iter().flatten() {
                if seen.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        assert_eq!(
            seen.len(),
            UNIQUE * COPIES,
            "{} of {} nodes cannot be reached from the entry point",
            UNIQUE * COPIES - seen.len(),
            UNIQUE * COPIES
        );
        seen
    };
    assert_eq!(reached.len(), UNIQUE * COPIES);

    let mut data = txn.datastore().unwrap();
    for (u, vector) in distinct.iter().enumerate() {
        let want: RapidHashSet<u64> = if u == 0 {
            (2..=5).collect()
        } else {
            (0..COPIES).map(|c| (u * COPIES + c + 1) as u64).collect()
        };
        let got: RapidHashSet<u64> = index
            .search(&mut data, vector.as_slice(), want.len(), None)
            .await
            .unwrap()
            .into_iter()
            .map(|neighbor| neighbor.id.0)
            .collect();
        assert_eq!(got, want, "group {u} after the merge");
    }
    drop(data);
    txn.discard().unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn every_copy_is_reachable_after_a_lossy_update_and_merge() {
    testo::action::execute::<State, ReachableAfterMerge, ReachableAfterMerge>(
        State::default(),
        &[ActionInstance::Sync(ReachableAfterMerge)],
    );
}

/// Copies of one fresh vector, as many as `R`, that arrive after the first
/// build.
const FRESH_COPIES: u64 = 24;
/// The notes the first build holds: its training threshold.
const FIRST_BUILD: u64 = 1_024;

#[derive(Clone, Debug, Serialize)]
struct FreshCopiesAfterMerge;

impl testo::prelude::Action for FreshCopiesAfterMerge {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(check_fresh_copies_after_merge());
    }
}

/// After the first build, `R` copies of one new vector arrive and the
/// background merge links them in a single slice. The merge links every
/// pending note before any back-edge lands, so the copies must be tied to one
/// another by then: every neighbour is owed all of them and keeps one.
async fn check_fresh_copies_after_merge() {
    let database = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let context = RequestContext::ambient();
    database.add_collection(&context, SDL).await.unwrap();
    let collection = database.get_collection("Note").unwrap().unwrap();
    let coll_id = collection.schema().resolved_root_id();
    let desc = collection.schema().indexes[0].clone();
    let index = VectorIndex::try_new(coll_id, desc.clone()).unwrap();
    let stored: Vec<Vec<f32>> = clustered(FIRST_BUILD as usize)
        .iter()
        .map(|vector| vector.iter().map(|&x| x as f32).collect())
        .collect();
    let mut stream = Stream(0x9911);
    let fresh: Vec<f32> = (0..DIMENSIONS).map(|_| stream.component() as f32).collect();

    let txn = database.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        for (at, vector) in stored.iter().enumerate() {
            let values = [NormalValue::Float32Array(vector.clone())];
            index.save(&mut data, at as u64 + 1, &values).await.unwrap();
        }
    }
    txn.commit().await.unwrap();
    database.rebuild_due_vector_indexes().await.unwrap();

    let txn = database.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        for c in 0..FRESH_COPIES {
            let values = [NormalValue::Float32Array(fresh.clone())];
            index
                .save(&mut data, FIRST_BUILD + c + 1, &values)
                .await
                .unwrap();
        }
    }
    txn.commit().await.unwrap();
    database.rebuild_due_vector_indexes().await.unwrap();

    let total = FIRST_BUILD + FRESH_COPIES;
    let txn = database.new_txn(true).await.unwrap();
    let mut data = txn.datastore().unwrap();
    {
        let store = KvNodeStore::new(&mut data, coll_id, desc.id, LIVE_EPOCH);
        let trained = store
            .get_aux(codec::TRAINED, b"")
            .await
            .unwrap()
            .expect("the index trained");
        let m = codec::decode_trained(&trained).unwrap().m as usize;
        let graph = store
            .get_aux(codec::GRAPH_STATE, b"")
            .await
            .unwrap()
            .expect("the graph state is written");
        let state = codec::decode_graph_state(&graph).unwrap();
        assert_eq!(state.live, total, "every node is merged");
        let mut edges = RapidHashMap::new();
        store
            .iterate_aux(codec::GRAPH, b"", &mut |key, value| {
                let ids = codec::decode_record(value, m)?
                    .neighbors
                    .into_iter()
                    .map(|(id, _)| id.0)
                    .collect::<Vec<_>>();
                edges.insert(codec::graph_id(key)?.0, ids);
                Ok(())
            })
            .await
            .unwrap();
        let entry = state.entry.expect("the graph has an entry").0;
        let mut seen = RapidHashSet::new();
        seen.insert(entry);
        let mut queue = VecDeque::from([entry]);
        while let Some(id) = queue.pop_front() {
            for &next in edges.get(&id).into_iter().flatten() {
                if seen.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        let stranded: Vec<u64> = (FIRST_BUILD + 1..=total)
            .filter(|id| !seen.contains(id))
            .collect();
        assert!(
            stranded.is_empty(),
            "{} of {FRESH_COPIES} copies cannot be reached from the entry point",
            stranded.len()
        );
    }

    let got: RapidHashSet<u64> = index
        .search(&mut data, fresh.as_slice(), FRESH_COPIES as usize, None)
        .await
        .unwrap()
        .into_iter()
        .map(|neighbor| neighbor.id.0)
        .collect();
    let want: RapidHashSet<u64> = (FIRST_BUILD + 1..=total).collect();
    assert_eq!(got, want, "a search returns every fresh copy");
    drop(data);
    txn.discard().unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.duplicates")]
fn a_merged_group_of_r_copies_is_reachable_and_searchable() {
    testo::action::execute::<State, FreshCopiesAfterMerge, FreshCopiesAfterMerge>(
        State::default(),
        &[ActionInstance::Sync(FreshCopiesAfterMerge)],
    );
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

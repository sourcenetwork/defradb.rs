//! The vector index running in a browser.

#![cfg(target_arch = "wasm32")]

use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::hnsw::Hnsw;
use db::index::vector::index::LIVE_EPOCH;
use db::index::vector::params::{Params, DEFAULT_M};
use db::index::vector::store::{KvNodeStore, MemoryNodeStore, Meta, Node, NodeId, VectorNodeStore};
use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, DocID, LensedAutoCommitFetcher,
    DB,
};
use defra_core::vector::{dot, squared_euclidean, Metric, Tier};
use defra_wasm::DefraClient;
use query::QueryRunner;
use schema::{
    DistanceMetric, IndexDescription, IndexKind, IndexedFieldDescription, VectorAlgorithm,
    VectorIndexDescription,
};
use serde_json::{json, Value};
use std::sync::Arc;
use storage::backends::regolith::RegolithStore;
use storage::corekv::Key;
use storage::keys::systemstore::CollectionKey;
use wasm_bindgen::JsValue;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

struct Corpus(u64);

impl Corpus {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn component(&mut self) -> f64 {
        let unit = (self.next_u64() >> 40) as f64 / (1u32 << 24) as f64;
        unit * 2.0 - 1.0
    }

    fn vector(&mut self, dimensions: usize) -> Vec<f64> {
        (0..dimensions).map(|_| self.component()).collect()
    }
}

fn reference_dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn reference_squared_euclidean(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

fn tolerance(terms: &[f64]) -> f64 {
    let magnitude: f64 = terms.iter().map(|t| t.abs()).sum();
    ((terms.len() + 1) as f64) * f64::EPSILON * magnitude.max(1.0)
}

#[wasm_bindgen_test]
fn the_build_selected_the_expected_tier() {
    let active = Tier::active();
    #[cfg(target_feature = "simd128")]
    assert_eq!(
        active,
        Tier::Simd128,
        "simd128 was enabled but not selected"
    );
    #[cfg(not(target_feature = "simd128"))]
    assert_eq!(
        active,
        Tier::Scalar,
        "no SIMD tier can exist without simd128"
    );
}

#[wasm_bindgen_test]
fn kernels_agree_with_a_scalar_reference() {
    let mut corpus = Corpus(0x5EED_1234);

    for dimensions in [1usize, 2, 3, 4, 7, 8, 15, 16, 17, 31, 64, 129, 768] {
        let a = corpus.vector(dimensions);
        let b = corpus.vector(dimensions);

        let products: Vec<f64> = a.iter().zip(&b).map(|(x, y)| x * y).collect();
        let got = dot(&a, &b);
        let want = reference_dot(&a, &b);
        assert!(
            (got - want).abs() <= tolerance(&products),
            "dot disagreed at {dimensions} dimensions: {got} vs {want}"
        );

        let squares: Vec<f64> = a.iter().zip(&b).map(|(x, y)| (x - y) * (x - y)).collect();
        let got = squared_euclidean(&a, &b);
        let want = reference_squared_euclidean(&a, &b);
        assert!(
            (got - want).abs() <= tolerance(&squares),
            "squared euclidean disagreed at {dimensions} dimensions: {got} vs {want}"
        );

        let narrow_a: Vec<f32> = a.iter().map(|x| *x as f32).collect();
        let narrow_b: Vec<f32> = b.iter().map(|x| *x as f32).collect();
        let widened_a: Vec<f64> = narrow_a.iter().map(|x| *x as f64).collect();
        let widened_b: Vec<f64> = narrow_b.iter().map(|x| *x as f64).collect();
        let products: Vec<f64> = widened_a
            .iter()
            .zip(&widened_b)
            .map(|(x, y)| x * y)
            .collect();
        let got = dot(&narrow_a, &narrow_b);
        let want = reference_dot(&widened_a, &widened_b);
        assert!(
            (got - want).abs() <= tolerance(&products),
            "f32 dot disagreed at {dimensions} dimensions: {got} vs {want}"
        );
    }
}

/// The `len` elements of `buffer` that start 8 bytes past a 16-byte
/// boundary: aligned for `f64` but not to 16, the alignment `load_direct`
/// may not assume. Where the allocator places `buffer` is its own business,
/// so the start is chosen from the address rather than assumed.
fn unaligned(buffer: &[f64], len: usize) -> &[f64] {
    let start = usize::from((buffer.as_ptr() as usize).is_multiple_of(16));
    &buffer[start..start + len]
}

#[wasm_bindgen_test]
fn kernels_agree_on_an_oddly_offset_slice() {
    let mut corpus = Corpus(0x0DD_1655);

    for dimensions in [2usize, 4, 6, 16, 30, 64] {
        let a_padded = corpus.vector(dimensions + 1);
        let b_padded = corpus.vector(dimensions + 1);
        let a = unaligned(&a_padded, dimensions);
        let b = unaligned(&b_padded, dimensions);
        assert_eq!(a.as_ptr() as usize % 16, 8, "fixture must stay unaligned");

        let products: Vec<f64> = a.iter().zip(b).map(|(x, y)| x * y).collect();
        let got = dot(a, b);
        let want = reference_dot(a, b);
        assert!(
            (got - want).abs() <= tolerance(&products),
            "dot disagreed on an unaligned {dimensions}-slice: {got} vs {want}"
        );

        let squares: Vec<f64> = a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).collect();
        let got = squared_euclidean(a, b);
        let want = reference_squared_euclidean(a, b);
        assert!(
            (got - want).abs() <= tolerance(&squares),
            "squared euclidean disagreed on an unaligned {dimensions}-slice: {got} vs {want}"
        );
    }
}

#[wasm_bindgen_test]
fn integral_widths_are_exact() {
    let a32 = [3i32, -4, 12, 0, 5];
    let b32 = [1i32, 2, -3, 7, 5];
    assert_eq!(dot(&a32, &b32), 3.0 - 8.0 - 36.0 + 0.0 + 25.0);

    let a64 = [3i64, -4, 12, 0, 5];
    let b64 = [1i64, 2, -3, 7, 5];
    assert_eq!(dot(&a64, &b64), 3.0 - 8.0 - 36.0 + 0.0 + 25.0);
    assert_eq!(squared_euclidean(&a64, &b64), 4.0 + 36.0 + 225.0 + 49.0);
}

#[wasm_bindgen_test]
fn cosine_holds_its_known_values() {
    let identical = Metric::Cosine.distance(&[3.0f64, 4.0], &[3.0f64, 4.0]);
    assert!(
        identical.abs() < 1e-12,
        "a vector is nearest itself: {identical}"
    );

    let orthogonal = Metric::Cosine.distance(&[1.0f64, 0.0], &[0.0f64, 1.0]);
    assert!(
        (orthogonal - 1.0).abs() < 1e-12,
        "orthogonal is 1: {orthogonal}"
    );

    let opposed = Metric::Cosine.distance(&[1.0f64, 0.0], &[-1.0f64, 0.0]);
    assert!((opposed - 2.0).abs() < 1e-12, "opposed is 2: {opposed}");

    let scaled = Metric::Cosine.distance(&[1.0f64, 2.0], &[100.0f64, 200.0]);
    assert!(scaled.abs() < 1e-9, "direction alone decides: {scaled}");
}

#[wasm_bindgen_test]
async fn the_graph_returns_the_nearest_neighbours() {
    const DIMENSIONS: usize = 16;
    const DOCUMENTS: usize = 200;
    const K: usize = 10;

    let mut corpus = Corpus(0xC0FFEE);
    let vectors: Vec<Vec<f64>> = (0..DOCUMENTS).map(|_| corpus.vector(DIMENSIONS)).collect();

    let mut graph = Hnsw::new(
        MemoryNodeStore::default(),
        Metric::Cosine,
        Params::new(DEFAULT_M),
        0xA5A5_A5A5,
    );
    for (i, vector) in vectors.iter().enumerate() {
        graph
            .insert(NodeId(i as u64 + 1), vector.as_slice())
            .await
            .expect("insert must succeed in the browser");
    }

    let query = &vectors[7];
    let hits = graph
        .search(query.as_slice(), K, None)
        .await
        .expect("search must succeed in the browser");

    assert_eq!(hits.len(), K, "the graph must return a full k");
    assert_eq!(
        hits[0].id,
        NodeId(8),
        "a corpus vector's nearest neighbour is its own document"
    );

    let mut exhaustive: Vec<(u64, f64)> = vectors
        .iter()
        .enumerate()
        .map(|(i, v)| (i as u64 + 1, Metric::Cosine.distance(query.as_slice(), v)))
        .collect();
    exhaustive.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let exact: Vec<u64> = exhaustive.iter().take(K).map(|(id, _)| *id).collect();
    let found: Vec<u64> = hits.iter().map(|hit| hit.id.0).collect();
    let overlap = found.iter().filter(|id| exact.contains(id)).count();
    assert!(
        overlap >= K - 1,
        "browser recall must match the host's: got {found:?}, exact {exact:?}"
    );
}

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.index.vector.browser")]
async fn browser_refuses_a_vector_index_kind_it_cannot_run() {
    let config = serde_wasm_bindgen::to_value(&json!({ "dbName": "vector_refused" })).unwrap();
    let mut client = DefraClient::create(config).await.unwrap();

    // The kinds whose build runs inside a write, with no sweep to yield it.
    for algorithm in ["IVF_PQ", "IVF_FLAT", "SSG"] {
        let error = client
            .add_collection(&format!(
                "type Doc {{ e: [Float32!] @index(vector: {{dimensions: 8, alg: {algorithm}}}) }}"
            ))
            .await
            .unwrap_err();
        let message = JsValue::from(error).as_string().unwrap_or_default();
        assert!(
            message.contains(algorithm),
            "the refusal must name the kind it refused: {message}"
        );
        assert!(
            message.contains("use 'hnsw' or 'flat' instead"),
            "the refusal must name a kind that works instead: {message}"
        );
    }

    // The sweep runs here, so the kinds it maintains are still declarable, and
    // so is the one that builds nothing: the refusal is not vector indexes.
    for (n, algorithm) in ["HNSW", "DISKANN", "FLAT"].into_iter().enumerate() {
        client
            .add_collection(&format!(
                "type Kept{n} {{ e: [Float32!] @index(vector: {{dimensions: 8, alg: {algorithm}}}) }}"
            ))
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "{algorithm} must still be declarable in the browser: {}",
                    JsValue::from(error).as_string().unwrap_or_default()
                )
            });
    }
}

/// An IVF index an earlier build declared, or another host replicated in,
/// must not make the store unopenable or its collection unpatchable.
///
/// The refusal above answers at declaration; the load and patch paths carry
/// stored descriptions they did not declare, so both must leave them alone —
/// the full-text language check makes the same split, for the same reason.
#[allow(clippy::arc_with_non_send_sync)]
#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.index.vector.browser")]
async fn a_stored_index_the_browser_cannot_run_still_loads_and_patches() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(Arc::clone(&store)).unwrap());
    let mut stored = db
        .add_collection(
            &defra_core::RequestContext::ambient(),
            "type Doc { title: String, e: [Float32!] }",
        )
        .await
        .unwrap()
        .remove(0);

    // Rewrite the stored definition to name IVF_FLAT on the vector field, which
    // is what a store written by native, or replicated in, would hold.
    stored.indexes = vec![IndexDescription {
        name: "e_vector_idx".into(),
        id: 1,
        fields: vec![IndexedFieldDescription {
            name: "e".into(),
            descending: false,
        }],
        unique: false,
        kind: Some(IndexKind::Vector(VectorIndexDescription::with_defaults(
            VectorAlgorithm::IvfFlat,
            DistanceMetric::Cosine,
            4,
        ))),
        auto_generated: false,
    }];
    let txn = db.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .set(
            &CollectionKey::new(&stored.version_id).bytes(),
            &serde_json::to_vec(&stored).unwrap(),
        )
        .await
        .unwrap();
    txn.commit().await.unwrap();
    drop(db);

    // Reopening must not fail, though this build cannot maintain the index.
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    let reopened = db.get_collection("Doc").unwrap().unwrap();
    assert_eq!(
        reopened.schema().indexes[0].vector().unwrap().algorithm,
        VectorAlgorithm::IvfFlat
    );

    // An unrelated declaration must still be accepted: a patch validates every
    // collection in the store, so a creation-scoped refusal that leaked into
    // that path would refuse here for an index the patch never mentions.
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type Other { n: Int }",
    )
    .await
    .expect("a stored index this build cannot run must not block a new collection");
}

/// A collection of lists, each with a vector, driven through the client so the
/// sweep, the owed drain and the reload all take their real paths.
async fn library_client(db_name: &str) -> DefraClient {
    let config = serde_wasm_bindgen::to_value(&json!({ "dbName": db_name })).unwrap();
    let mut client = DefraClient::create(config).await.unwrap();
    client
        .add_collection(
            "type Track { title: String, e: [Float32!] @index(vector: {dimensions: 4, alg: HNSW}) }",
        )
        .await
        .unwrap();
    client
}

/// The same client reopened on `db_name`, whose schema is already in the store
/// the first client persisted: adding it again must keep what is there rather
/// than refuse the reload.
async fn reloaded_client(db_name: &str) -> DefraClient {
    let config = serde_wasm_bindgen::to_value(&json!({ "dbName": db_name })).unwrap();
    let mut client = DefraClient::create(config).await.unwrap();
    client
        .add_collection_if_missing(
            "type Track { title: String, e: [Float32!] @index(vector: {dimensions: 4, alg: HNSW}) }",
        )
        .await
        .unwrap();
    client
}

fn track_input(title: &str, vector: [f64; 4]) -> String {
    format!(
        r#"{{title: "{title}", e: [{}, {}, {}, {}]}}"#,
        vector[0], vector[1], vector[2], vector[3]
    )
}

/// `k` nearest titles by exhaustive scan of the same document set, so the
/// index is checked against the answer rather than against itself. Cosine, the
/// metric an `alg:` index defaults to, so the scan and the index rank alike.
fn expected_nearest(vectors: &[(String, [f64; 4])], query: [f64; 4], k: usize) -> Vec<String> {
    let cosine = |v: [f64; 4]| {
        let dot: f64 = (0..4).map(|i| v[i] * query[i]).sum();
        let scale = v.iter().map(|x| x * x).sum::<f64>().sqrt()
            * query.iter().map(|x| x * x).sum::<f64>().sqrt();
        if scale == 0.0 {
            0.0
        } else {
            dot / scale
        }
    };
    let mut scored: Vec<(f64, String)> = vectors
        .iter()
        .map(|(title, v)| (cosine(*v), title.clone()))
        .collect();
    // Nearest first, as `order: {sim: DESC}` returns them.
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(k).map(|(_, t)| t).collect()
}

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.index.vector.browser")]
async fn the_vector_index_stays_correct_across_many_writes_and_a_reload() {
    let db_name = "vector_sweep_reload";
    let mut client = library_client(db_name).await;

    // Deterministic, so a failure is reproducible: a spread corpus, then
    // updates, then deletes. The counts are chosen so the deletes put the
    // graph past `Hnsw::should_rebuild`'s threshold (waste at least 64 and at
    // least a quarter of the live count) and a rebuild is genuinely owed by
    // the time the reload opens the database again.
    let mut corpus = Corpus(0x5EE9_1234);
    let mut live: Vec<(String, [f64; 4])> = Vec::new();
    for i in 0..160 {
        let vector = [
            corpus.component(),
            corpus.component(),
            corpus.component(),
            corpus.component(),
        ];
        let title = format!("track-{i:03}");
        let created: Value = serde_wasm_bindgen::from_value(
            client
                .exec_request(
                    &format!(
                        "mutation {{ add_Track(input: {}) {{ title }} }}",
                        track_input(&title, vector)
                    ),
                    JsValue::UNDEFINED,
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(created["gql"].get("errors").is_none(), "{created}");
        live.push((title, vector));
    }

    // Updates: replace every third vector in place. The index must forget the
    // old vector, not merely add the new one.
    for i in (0..live.len()).step_by(3) {
        let moved = [
            corpus.component(),
            corpus.component(),
            corpus.component(),
            corpus.component(),
        ];
        let title = live[i].0.clone();
        let updated: Value = serde_wasm_bindgen::from_value(
            client
                .exec_request(
                    &format!(
                        "mutation {{ update_Track(filter: {{title: {{_eq: \"{title}\"}}}}, input: {}) {{ title }} }}",
                        track_input(&title, moved)
                    ),
                    JsValue::UNDEFINED,
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(updated["gql"].get("errors").is_none(), "{updated}");
        live[i].1 = moved;
    }

    // Deletes: drop three in five, leaving 64 live against 96 tombstones, so
    // the graph is past the rebuild threshold and the deleted vectors must
    // stop being reachable.
    let mut survivors = Vec::new();
    let mut deleted_titles: Vec<String> = Vec::new();
    for (i, (title, vector)) in live.into_iter().enumerate() {
        if i % 5 < 3 {
            let deleted: Value = serde_wasm_bindgen::from_value(
                client
                    .exec_request(
                        &format!(
                            "mutation {{ delete_Track(filter: {{title: {{_eq: \"{title}\"}}}}) {{ title }} }}"
                        ),
                        JsValue::UNDEFINED,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(deleted["gql"].get("errors").is_none(), "{deleted}");
            deleted_titles.push(title);
        } else {
            survivors.push((title, vector));
        }
    }

    let k = 5;
    let mut queries = Vec::new();
    for _ in 0..6 {
        queries.push([
            corpus.component(),
            corpus.component(),
            corpus.component(),
            corpus.component(),
        ]);
    }

    let expected: Vec<Vec<String>> = queries
        .iter()
        .map(|q| expected_nearest(&survivors, *q, k))
        .collect();

    /// The titles one nearest-neighbour query returns, checked against the
    /// exhaustive answer and against what must not be reachable.
    async fn nearest(
        client: &DefraClient,
        query: [f64; 4],
        k: usize,
        expected: &[String],
        deleted: &[String],
    ) -> Vec<String> {
        let result: Value = serde_wasm_bindgen::from_value(
            client
                .exec_request(
                    &format!(
                        "{{ Track(order: {{_alias: {{sim: DESC}}}}, limit: {k}) {{ title sim: SIMILARITY(e: {{vector: [{}, {}, {}, {}]}}) }} }}",
                        query[0], query[1], query[2], query[3]
                    ),
                    JsValue::UNDEFINED,
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(result["gql"].get("errors").is_none(), "{result}");
        let found: Vec<String> = result["gql"]["data"]["Track"]
            .as_array()
            .expect("a nearest-neighbour result set")
            .iter()
            .map(|row| row["title"].as_str().unwrap().to_string())
            .collect();

        // A delete must be gone, not merely ranked low. Search skips a
        // tombstoned node itself, so this holds whether or not a rebuild has
        // reclaimed it yet; it checks the delete reached the index at all.
        for gone in deleted {
            assert!(
                !found.contains(gone),
                "deleted {gone} must not be reachable, got {found:?}"
            );
        }

        assert_eq!(
            found.len(),
            k,
            "a nearest-neighbour query must return a full k: got {found:?}"
        );
        let mut distinct = found.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(
            distinct.len(),
            k,
            "a nearest-neighbour query must return distinct titles: got {found:?}"
        );

        // The graph is approximate, so recall is checked as the host's own
        // graph test checks it: at most one of `k` may differ.
        let overlap = found
            .iter()
            .filter(|title| expected.contains(title))
            .count();
        assert!(
            overlap + 1 >= k,
            "the graph must agree with the exhaustive answer: got {found:?}, want {expected:?}"
        );
        found
    }

    let mut before_reload = Vec::new();
    for (i, query) in queries.iter().enumerate() {
        before_reload.push(nearest(&client, *query, k, &expected[i], &deleted_titles).await);
    }

    // Close and reopen: the index is read back from what the writes committed,
    // and the reopened database starts its own sweep on the first pass. Every
    // answer must still agree with the exhaustive one and no deleted document
    // may come back. The graph is approximate, so a reload may legitimately
    // order a tie differently; it may not lose more than the same one-of-`k`
    // the pre-reload checks allow.
    client.close().await.unwrap();
    let client = reloaded_client(db_name).await;

    for (i, query) in queries.iter().enumerate() {
        let after = nearest(&client, *query, k, &expected[i], &deleted_titles).await;
        let kept = after
            .iter()
            .filter(|title| before_reload[i].contains(title))
            .count();
        assert!(
            kept + 1 >= k,
            "query {i} must answer as it did before the reload: got {after:?}, had {:?}",
            before_reload[i]
        );
    }
}

/// Two HNSW indexes on one collection, so one sweep has two slices to walk.
const SWEEP_SDL: &str = "type Track { title: String, e: [Float32!] @index(vector: {dimensions: 4, alg: HNSW}), f: [Float32!] @index(vector: {dimensions: 4, alg: HNSW}) }";

/// The `(short id, index id)` pair a sweep walks for each index of `Track`.
fn sweep_indexes(db: &Arc<DB>) -> Vec<(u32, u32)> {
    let collection = db.require_collection("Track").unwrap();
    let short_id = collection.resolved_root_id();
    collection
        .schema()
        .indexes
        .iter()
        .filter(|index| index.vector().is_some())
        .map(|index| (short_id, index.id))
        .collect()
}

/// One index's stored graph counters, read on a snapshot.
async fn stored_meta(db: &Arc<DB>, (short_id, index_id): (u32, u32)) -> Meta {
    let txn = db.new_txn(true).await.unwrap();
    let meta = {
        let mut view = txn.datastore().unwrap();
        let store = KvNodeStore::new(&mut view, short_id, index_id, LIVE_EPOCH);
        store.get_meta().await.unwrap().expect("a built graph")
    };
    let _ = txn.discard();
    meta
}

/// One index's stored node, read on a snapshot.
async fn stored_node(db: &Arc<DB>, (short_id, index_id): (u32, u32), id: NodeId) -> Option<Node> {
    let txn = db.new_txn(true).await.unwrap();
    let node = {
        let mut view = txn.datastore().unwrap();
        let store = KvNodeStore::new(&mut view, short_id, index_id, LIVE_EPOCH);
        store.get_node(id).await.unwrap()
    };
    let _ = txn.discard();
    node
}

/// A Track document's local short ID, read on a snapshot.
async fn track_doc_short_id(db: &Arc<DB>, doc_id: &str) -> u64 {
    let doc_id: DocID = doc_id.parse().expect("a document ID");
    let collection = db.require_collection("Track").unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let short_id = {
        let system = txn.systemstore().unwrap();
        collection
            .resolve_doc_short_id(&system, &doc_id)
            .await
            .unwrap()
            .expect("a Track document short ID")
    };
    let _ = txn.discard();
    short_id
}

/// The client's own runner over `db`, so writes take the path a page's
/// mutation takes.
#[allow(clippy::arc_with_non_send_sync)]
fn page_runner(db: &Arc<DB>) -> QueryRunner {
    QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(db)),
        DbCollectionProvider::new_arc(Arc::clone(db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(db))),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(Arc::clone(db))))
}

/// The sweep on the page's one worker: the driver `DefraClient` starts, over
/// the same database, must rebuild a graph its tombstones have wasted.
///
/// Tombstones alone would not prove it: search skips a deleted node itself, so
/// only the graph's own counters show whether anything reclaimed them. A
/// rebuild is due at 64 tombstones or a quarter of the live count, whichever
/// is larger. `waste` falling from 96 to zero with the live count unchanged is
/// what a completed rebuild leaves behind: nothing else writes that counter.
#[allow(clippy::arc_with_non_send_sync)]
#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.index.vector.browser")]
async fn the_page_sweep_rebuilds_a_wasted_graph() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::open_from_arc(store).await.unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), SWEEP_SDL)
        .await
        .unwrap();
    let runner = page_runner(&db);
    let indexes = sweep_indexes(&db);

    let mut corpus = Corpus(0x3959_0001);
    for i in 0..160 {
        let vector = corpus.vector(4);
        let created = runner
            .execute_mutation_with_identity_and_vars(
                &format!(
                    r#"mutation {{ add_Track(input: {{title: "t{i:03}", e: {vector:?}, f: {vector:?}}}) {{ title }} }}"#
                ),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(created.get("add_Track").is_some(), "{created}");
    }
    // Three in five go, leaving 64 live against 96 tombstones: past both
    // terms of the rebuild trigger.
    for i in (0..160).filter(|i| i % 5 < 3) {
        let deleted = runner
            .execute_mutation_with_identity_and_vars(
                &format!(
                    r#"mutation {{ delete_Track(filter: {{title: {{_eq: "t{i:03}"}}}}) {{ title }} }}"#
                ),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(deleted.get("delete_Track").is_some(), "{deleted}");
    }

    for index in &indexes {
        let meta = stored_meta(&db, *index).await;
        assert_eq!(meta.live, 64, "the live count the sweep reads: {meta:?}");
        assert!(
            meta.waste >= 64 && meta.waste >= meta.live / 4,
            "the fixture must owe a rebuild: {meta:?}"
        );
    }

    // Exactly the driver the client spawns: the same `Weak<DB>`, the page's
    // timer replaced by one that returns at once, so each round is immediate.
    let sweep = DB::run_vector_rebuild_sweep(Arc::downgrade(&db), |_| futures::future::ready(()));
    futures::pin_mut!(sweep);

    // Polled by hand rather than spawned, so a poll that comes back `Pending`
    // is visible: the sweep is bounded, and this is the boundary.
    let mut boundaries = 0;
    let mut wrote_mid_sweep = false;
    let mut late_vector = None;
    let mut late_doc_id = None;
    let mut polls = 0;
    loop {
        polls += 1;
        assert!(polls < 512, "the sweep must finish, not spin");
        let settled = {
            let mut zero = true;
            for index in &indexes {
                zero &= stored_meta(&db, *index).await.waste == 0;
            }
            zero
        };
        if settled && boundaries > 0 {
            break;
        }
        if futures::poll!(sweep.as_mut()).is_pending() {
            boundaries += 1;
            // A slice boundary holds no lock and no open transaction: a page's
            // write must land here, with the sweep suspended mid-pass.
            if !wrote_mid_sweep {
                let vector = corpus.vector(4);
                let late = page_runner(&db)
                    .execute_mutation_with_identity_and_vars(
                        &format!(
                            r#"mutation {{ add_Track(input: {{title: "late", e: {vector:?}, f: {vector:?}}}) {{ _docID title }} }}"#
                        ),
                        None,
                        None,
                    )
                    .await
                    .expect("a write must land while the sweep is suspended");
                assert!(late.get("add_Track").is_some(), "{late}");
                let added = &late["add_Track"];
                let row = added
                    .as_array()
                    .and_then(|rows| rows.first())
                    .unwrap_or(added);
                late_doc_id = Some(
                    row["_docID"]
                        .as_str()
                        .expect("the late document's _docID")
                        .to_string(),
                );
                late_vector = Some(vector);
                wrote_mid_sweep = true;
            }
            // Let whatever the sweep is waiting on settle before polling again.
            gloo_timers::future::TimeoutFuture::new(0).await;
        }
    }

    assert!(
        boundaries > 0,
        "the sweep must come back Pending between indexes, not run in one poll"
    );
    assert!(wrote_mid_sweep, "the sweep must reach a slice boundary");
    let late_vector = late_vector.expect("the mid-sweep write set its vector");
    let late_doc_id = late_doc_id.expect("the mid-sweep write returned its document ID");
    let late_short_id = track_doc_short_id(&db, &late_doc_id).await;
    let expected_vector = Metric::Cosine.prepare(&late_vector);

    for index in &indexes {
        let meta = stored_meta(&db, *index).await;
        // From 96 tombstones to none: the sweep dropped them, and nothing else
        // writes `waste`.
        assert_eq!(
            meta.waste, 0,
            "the rebuilt graph carries no waste: {meta:?}"
        );
        // 64 survivors plus the committed late write, which landed at a slice
        // boundary before either rebuild.
        assert_eq!(
            meta.live, 65,
            "the rebuilt graph holds every live vector: {meta:?}"
        );
        let node = stored_node(&db, *index, NodeId(late_short_id))
            .await
            .expect("the late vector must be in the rebuilt graph");
        assert!(!node.deleted, "the late vector must be live: {node:?}");
        assert_eq!(node.vector.len(), expected_vector.len());
        assert!(
            node.vector
                .iter()
                .zip(&expected_vector)
                .all(|(got, want)| (*got - *want).abs() <= 1e-5),
            "the rebuilt graph must retain the late vector: got {:?}, want {expected_vector:?}",
            node.vector
        );
    }

    // A graph the page rebuilt must still answer, with nothing deleted in it.
    let nearest = runner
        .execute_query_with_identity_and_vars(
            r#"{ Track(order: {_alias: {sim: DESC}}, limit: 5) { title sim: SIMILARITY(e: {vector: [1, 0, 0, 0]}) } }"#,
            None,
            None,
        )
        .await;
    assert!(!nearest.has_errors(), "{:?}", nearest.errors);
    let nearest = nearest.data.unwrap();
    let titles: Vec<&str> = nearest["Track"]
        .as_array()
        .expect("a nearest-neighbour result set")
        .iter()
        .map(|row| row["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles.len(), 5, "{nearest}");
    for i in (0..160).filter(|i| i % 5 < 3) {
        let gone = format!("t{i:03}");
        assert!(
            !titles.contains(&gone.as_str()),
            "a deleted {gone} must not be reachable: {titles:?}"
        );
    }
}

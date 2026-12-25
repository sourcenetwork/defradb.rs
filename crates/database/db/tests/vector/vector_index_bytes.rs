//! What one indexed vector costs a trained DiskANN index, with the index
//! keeping a copy of the vector in each node (the layout before
//! `defra.index.vector.diskann_codes_only`) and with it reading the vector from
//! the document instead.
//!
//! `#[ignore]`: a measurement, not a check. Both runs index the same corpus with
//! the same parameters on the same backend and past the training threshold, so
//! the difference is the copies of the vectors, measured rather than derived.
//!
//! ```text
//! DIMS=768 DOCS=1200 \
//!   cargo test --release -p db --test vector vector_index_bytes -- --ignored --nocapture
//! ```
//!
//! Prints one `BYTES` line per layout: the index epoch's bytes per vector, the
//! bytes each node's own value takes, and the vector bytes those values hold.

use std::sync::Arc;

use crate::support::Corpus;
use db::index::vector::codec::{decode_node, encode_node};
use db::index::vector::documents::VectorField;
use db::index::vector::engine::diskann::TRAIN_THRESHOLD;
use db::index::vector::index::{VectorIndex, LIVE_EPOCH};
use db::DbDocMutator;
use db::DB;
use document::Document;
use document::NormalValue;
use query::mutator::DocMutator;
use schema::{
    CollectionVersion, DistanceMetric, IndexDescription, IndexedFieldDescription, VectorAlgorithm,
    VectorIndexDescription,
};
use storage::corekv::{IterOptions, Key, Reader, Store};
use storage::index::CollectionIndex;
use storage::keys::datastore::{vector_epoch_prefix, VectorIndexKey};
use storage::RegolithStore;

const COLLECTION_NAME: &str = "Embeddings";
const INDEX_NAME: &str = "by_embedding";
const INDEX_ID: u32 = 1;
const SEED: u64 = 0xB17E_5EED;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// `documents` indexed vectors and `queries` probes from one clustered
/// distribution, the shape a real embedding corpus has: uniform random vectors
/// are near-orthogonal, where no approximate index recalls anything.
fn corpus(dimensions: usize, documents: usize, queries: usize) -> (Vec<Vec<f32>>, Vec<Vec<f32>>) {
    let clusters = env("CLUSTERS").parse().unwrap_or(50);
    let spread = env("SPREAD").parse().unwrap_or(0.25);
    let mut all = Corpus::new(SEED).clustered(documents + queries, dimensions, clusters, spread);
    let probes = all.split_off(documents);
    (all, probes)
}

/// Merges every pending insert into the graph, as the background sweep does,
/// so a search measures a settled index and not a pending set it scans whole.
async fn settle(db: &DB) {
    for _ in 0..200 {
        db.rebuild_due_vector_indexes().await.unwrap();
    }
}

/// The fraction of each query's exact ten the search found: `hits` hold short
/// ids, which are one more than the vector's position in the corpus.
fn recall(vectors: &[Vec<f32>], queries: &[Vec<f32>], hits: &[Vec<u64>]) -> f64 {
    let mut found = 0;
    for (query, hit) in queries.iter().zip(hits) {
        let exact: Vec<u64> = crate::support::scored(vectors, query, 10)
            .into_iter()
            .map(|id| id.0 + 1)
            .collect();
        found += hit.iter().filter(|id| exact.contains(id)).count();
    }
    found as f64 / (10 * queries.len()) as f64
}

fn described(dimensions: usize) -> IndexDescription {
    IndexDescription {
        name: INDEX_NAME.to_string(),
        id: INDEX_ID,
        fields: vec![IndexedFieldDescription {
            name: "embedding".to_string(),
            descending: false,
        }],
        unique: false,
        kind: None,
        auto_generated: false,
    }
    .as_vector(VectorIndexDescription {
        algorithm: VectorAlgorithm::DiskAnn,
        metric: DistanceMetric::Cosine,
        dimensions: dimensions as u32,
        hnsw: None,
        ivfpq: None,
        ivfflat: None,
        ssg: None,
        diskann: Some(schema::DiskAnnParams::default()),
        maintenance: Default::default(),
        deferred: None,
    })
}

fn sdl(dimensions: usize) -> String {
    format!(
        r#"type {COLLECTION_NAME} {{
            embedding: [Float32!] @index(name: "{INDEX_NAME}", vector: {{dimensions: {dimensions}, diskann: {{codesOnly: true}}}})
        }}"#
    )
}

fn document(version: &Arc<CollectionVersion>, vector: Vec<f32>) -> Document {
    let mut doc = Document::new(Arc::clone(version));
    doc.set("embedding", NormalValue::Float32Array(vector))
        .unwrap();
    doc
}

async fn measure<R>(data: &R, prefix: Vec<u8>) -> (u64, u64)
where
    R: Reader + ?Sized,
{
    let mut iter = data
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .unwrap();
    let (mut key_bytes, mut value_bytes) = (0, 0);
    while let Some(pair) = iter.next().await.unwrap() {
        key_bytes += pair.key.len() as u64;
        value_bytes += pair.value.len() as u64;
    }
    iter.close().await.unwrap();
    (key_bytes, value_bytes)
}

/// The index's own bytes: the epoch's keys, then the nodes' values broken down.
async fn report<R>(data: &R, collection_short_id: u32) -> (u64, u64, u64)
where
    R: Reader + ?Sized,
{
    let (epoch_keys, epoch_values) = measure(
        data,
        vector_epoch_prefix(collection_short_id, INDEX_ID, LIVE_EPOCH),
    )
    .await;
    let prefix = VectorIndexKey::node_prefix(collection_short_id, INDEX_ID, LIVE_EPOCH).bytes();
    let mut iter = data
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .unwrap();
    let (mut nodes, mut node_values, mut vector_bytes) = (0u64, 0u64, 0u64);
    while let Some(pair) = iter.next().await.unwrap() {
        let node = decode_node(&pair.value).unwrap();
        nodes += 1;
        node_values += encode_node(&node).len() as u64;
        vector_bytes += node.vector.len() as u64 * 4;
    }
    iter.close().await.unwrap();
    (
        epoch_keys + epoch_values,
        node_values / nodes.max(1),
        vector_bytes,
    )
}

/// The index written as it was before this layout: `VectorIndex::try_new` with
/// no documents behind it, so every node keeps its vector.
async fn with_vectors(dimensions: usize, vectors: &[Vec<f32>]) -> (u64, u64, u64, u64) {
    let dir = tempfile::tempdir().unwrap();
    let store = RegolithStore::open(dir.path()).unwrap();
    let index = VectorIndex::try_new(1, described(dimensions)).unwrap();
    let mut txn = store.new_txn(false).await.unwrap();
    for (position, vector) in vectors.iter().enumerate() {
        index
            .save(
                &mut txn,
                position as u64 + 1,
                &[NormalValue::Float32Array(vector.clone())],
            )
            .await
            .unwrap();
    }
    txn.commit().await.unwrap();
    // Settled, as the sweep leaves it.
    let mut txn = store.new_txn(false).await.unwrap();
    while let Some(plan) = index.merge_plan(&mut txn).await.unwrap() {
        index.merge(&mut txn, plan).await.unwrap();
    }
    txn.commit().await.unwrap();
    let txn = store.new_txn(true).await.unwrap();
    let (index_bytes, node_values, vector_bytes) = report(txn.as_ref(), 1).await;
    txn.discard();
    (index_bytes, node_values, vector_bytes, 0)
}

/// Writes one document per vector the way a node does for each mutation: a
/// request of its own through `AutoCommitMutator`. `WRITE=transaction` writes
/// them all in one explicit transaction instead, the path a bulk load takes.
async fn populate(db: &Arc<DB>, version: &Arc<CollectionVersion>, vectors: &[Vec<f32>]) {
    if env("WRITE") == "transaction" {
        populate_in_one_transaction(db, version, vectors).await;
        return;
    }
    let mutator = db::AutoCommitMutator::new(Arc::clone(db));
    for vector in vectors {
        mutator
            .create(COLLECTION_NAME, document(version, vector.clone()))
            .await
            .unwrap();
    }
}

async fn populate_in_one_transaction(
    db: &Arc<DB>,
    version: &Arc<CollectionVersion>,
    vectors: &[Vec<f32>],
) {
    let mut txn = db.new_txn(false).await.unwrap();
    txn.make_explicit();
    let mutator = DbDocMutator::new(Arc::clone(db), txn);
    for vector in vectors {
        mutator
            .create(COLLECTION_NAME, document(version, vector.clone()))
            .await
            .unwrap();
    }
    mutator
        .take_txn()
        .await
        .unwrap()
        .force_commit()
        .await
        .unwrap();
}

/// The index as it is now: documents with a DiskANN index over them, so a
/// trained node is an id and a tombstone and the vector is read from the
/// document.
async fn codes_only(dimensions: usize, vectors: &[Vec<f32>]) -> (u64, u64, u64, u64) {
    let dir = tempfile::tempdir().unwrap();
    let store = RegolithStore::open(dir.path()).unwrap();
    let db = Arc::new(DB::new(store).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), &sdl(dimensions))
        .await
        .unwrap();
    let collection = db
        .get_collection(COLLECTION_NAME)
        .unwrap()
        .expect("the collection exists");
    let version = Arc::new(collection.schema().clone());
    let collection_short_id = version.resolved_root_id();
    assert!(
        VectorField::on(&collection, &collection.schema().indexes[0]).is_some(),
        "the index reads the field it indexes"
    );

    populate(&db, &version, vectors).await;
    settle(&db).await;

    let txn = db.new_txn(true).await.unwrap();
    let (index_bytes, node_values, vector_bytes) = {
        let data = txn.datastore().unwrap();
        report(&data, collection_short_id).await
    };
    txn.force_discard().unwrap();

    // The documents' own bytes: the copy the old layout duplicated.
    let total = {
        let store_txn = db.store().new_txn(true).await.unwrap();
        let (key_bytes, value_bytes) = measure(store_txn.as_ref(), Vec::new()).await;
        store_txn.discard();
        key_bytes + value_bytes
    };
    (index_bytes, node_values, vector_bytes, total)
}

#[test]
#[ignore = "a measurement"]
fn vector_index_bytes() {
    workers::block_on(async {
        let dimensions: usize = env("DIMS").parse().unwrap_or(768);
        let documents: usize = env("DOCS").parse().unwrap_or(1_200);
        // Below the threshold the index never trains and both layouts are the
        // same one, so the comparison would measure nothing.
        assert!(
            documents as u64 > TRAIN_THRESHOLD,
            "a corpus below DiskANN's training threshold never trains"
        );

        let (vectors, _) = corpus(dimensions, documents, 0);
        let (before_index, before_node, before_vectors, _) =
            with_vectors(dimensions, &vectors).await;
        let (after_index, after_node, after_vectors, after_total) =
            codes_only(dimensions, &vectors).await;
        for (layout, index, node, vectors) in [
            ("vectors", before_index, before_node, before_vectors),
            ("codes-only", after_index, after_node, after_vectors),
        ] {
            println!(
                "BYTES diskann layout={layout} dims={dimensions} docs={documents}: \
                 index={index}B per-vector={:.0}B node-value={node}B \
                 vector-bytes-in-nodes={vectors}B per-vector={:.0}B",
                index as f64 / documents as f64,
                vectors as f64 / documents as f64,
            );
        }
        println!(
            "BYTES diskann dims={dimensions} docs={documents}: before={:.0}B/vector \
             after={:.0}B/vector saved={:.0}B/vector ({:.1}%), store={after_total}B per-document={:.0}B",
            before_index as f64 / documents as f64,
            after_index as f64 / documents as f64,
            (before_index.saturating_sub(after_index)) as f64 / documents as f64,
            100.0 * before_index.saturating_sub(after_index) as f64 / before_index.max(1) as f64,
            after_total as f64 / documents as f64,
        );
    })
    .unwrap();
}

/// The epoch's bytes by aux kind: the byte after the epoch prefix names it
/// (`g` graph records, `b` codebooks, `n` nodes).
async fn kind_breakdown<R>(data: &R, collection_short_id: u32, documents: usize, code_len: usize)
where
    R: Reader + ?Sized,
{
    let prefix = vector_epoch_prefix(collection_short_id, INDEX_ID, LIVE_EPOCH);
    let mut iter = data
        .iterator(IterOptions::new().with_prefix(prefix.clone()))
        .await
        .unwrap();
    let mut kinds: std::collections::BTreeMap<char, (u64, u64)> = Default::default();
    let mut edges = 0u64;
    while let Some(pair) = iter.next().await.unwrap() {
        let kind = pair.key[prefix.len()] as char;
        let entry = kinds.entry(kind).or_default();
        entry.0 += 1;
        entry.1 += pair.value.len() as u64;
        if kind == 'g' {
            // A graph record is `code | u32 neighbour count | neighbours`.
            edges +=
                u32::from_le_bytes(pair.value[code_len..code_len + 4].try_into().unwrap()) as u64;
        }
    }
    iter.close().await.unwrap();
    for (kind, (entries, values)) in kinds {
        println!(
            "KIND {kind}: entries={entries} values={values}B per-vector={:.0}B",
            values as f64 / documents as f64
        );
        if kind == 'g' {
            println!(
                "DEGREE average out-degree={:.1} over {entries} records (code {code_len}B, edge {}B)",
                edges as f64 / entries.max(1) as f64,
                8 + code_len,
            );
        }
    }
}

fn percentile(sorted: &[std::time::Duration], p: f64) -> std::time::Duration {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

/// Searches `queries` once each on its own read transaction, as a client does.
async fn time_searches(
    db: &DB,
    index: &VectorIndex,
    queries: &[Vec<f32>],
) -> (Vec<Vec<u64>>, Vec<std::time::Duration>, u64) {
    let (mut hits, mut times, mut reads) = (Vec::new(), Vec::new(), 0);
    for query in queries {
        let txn = db.new_txn(true).await.unwrap();
        let mut view = txn.datastore().unwrap();
        let start = std::time::Instant::now();
        let (found, count, _) = index
            .search_counted(&mut view, query, 10, None, true)
            .await
            .unwrap();
        times.push(start.elapsed());
        reads += count;
        hits.push(found.into_iter().map(|n| n.id.0).collect());
        drop(view);
        txn.force_discard().unwrap();
    }
    times.sort();
    (hits, times, reads)
}

/// Rewrites every node with the vector its document holds: the layout before
/// this change, over the same graph, so the two searches differ only in where
/// the vector is read.
async fn put_vectors_back(db: &DB, collection: &db::collection::Collection, short_id: u32) {
    use db::index::vector::store::{KvNodeStore, VectorNodeStore};
    let desc = collection.schema().indexes[0].clone();
    let txn = db.new_txn(false).await.unwrap();
    {
        let mut view = txn.datastore().unwrap();
        let mut nodes = Vec::new();
        let store = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH)
            .reading_documents(VectorField::on(collection, &desc));
        store
            .iterate_nodes(&mut |node| {
                nodes.push(node);
                Ok(())
            })
            .await
            .unwrap();
        let mut store = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH);
        for node in nodes {
            store.put_node(node).await.unwrap();
        }
        drop(store);
        drop(view);
    }
    txn.commit().await.unwrap();
}

#[test]
#[ignore = "a measurement"]
fn rerank_latency() {
    workers::block_on(async {
        let dimensions: usize = env("DIMS").parse().unwrap_or(768);
        let documents: usize = env("DOCS").parse().unwrap_or(1_200);
        let rounds: usize = env("QUERIES").parse().unwrap_or(300);
        let dir = tempfile::tempdir().unwrap();
        let store = RegolithStore::open(dir.path()).unwrap();
        let db = Arc::new(DB::new(store).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), &sdl(dimensions))
            .await
            .unwrap();
        let collection = db.get_collection(COLLECTION_NAME).unwrap().unwrap();
        let version = Arc::new(collection.schema().clone());
        let short_id = version.resolved_root_id();
        let desc = collection.schema().indexes[0].clone();
        // A code is one byte per subquantizer, however many the width resolves to.
        let code_len = desc
            .vector()
            .and_then(|vector| vector.diskann.as_ref())
            .expect("a DiskANN index")
            .resolved_m(dimensions);
        let (vectors, queries) = corpus(dimensions, documents, rounds);
        populate(&db, &version, &vectors).await;
        settle(&db).await;

        let txn = db.new_txn(true).await.unwrap();
        let data = txn.datastore().unwrap();
        println!("-- codes-only layout");
        kind_breakdown(&data, short_id, documents, code_len).await;
        drop(data);
        txn.force_discard().unwrap();

        let index = VectorIndex::try_new(short_id, desc.clone())
            .unwrap()
            .over_collection(&collection);
        // Warm the caches both layouts share.
        let _ = time_searches(&db, &index, &queries[..20.min(rounds)]).await;
        let (codes_hits, codes_times, codes_reads) = time_searches(&db, &index, &queries).await;

        put_vectors_back(&db, &collection, short_id).await;
        let txn = db.new_txn(true).await.unwrap();
        let data = txn.datastore().unwrap();
        println!("-- vectors-in-nodes layout");
        kind_breakdown(&data, short_id, documents, code_len).await;
        drop(data);
        txn.force_discard().unwrap();
        let _ = time_searches(&db, &index, &queries[..20.min(rounds)]).await;
        let (vector_hits, vector_times, vector_reads) = time_searches(&db, &index, &queries).await;
        let same = codes_hits
            .iter()
            .zip(&vector_hits)
            .filter(|(codes, vectors)| codes == vectors)
            .count();
        println!(
            "LATENCY dims={dimensions} docs={documents} queries={rounds} k=10: \
             codes-only p50={:?} p95={:?} reads/query={:.1} recall@10={:.3} | \
             vectors p50={:?} p95={:?} reads/query={:.1} recall@10={:.3} | same result lists {same}/{rounds}",
            percentile(&codes_times, 0.5),
            percentile(&codes_times, 0.95),
            codes_reads as f64 / rounds as f64,
            recall(&vectors, &queries, &codes_hits),
            percentile(&vector_times, 0.5),
            percentile(&vector_times, 0.95),
            vector_reads as f64 / rounds as f64,
            recall(&vectors, &queries, &vector_hits),
        );
    })
    .unwrap();
}

/// Admits one node in 200: a filter that leaves fewer than `k` graph
/// candidates, so the search falls back to the exact scan.
struct AdmitFew;

impl db::index::vector::engine::ann::Admit for AdmitFew {
    fn admits(&self, id: db::index::vector::store::NodeId) -> bool {
        id.0 % 200 == 7
    }
}

async fn time_filtered(
    db: &DB,
    index: &VectorIndex,
    queries: &[Vec<f32>],
) -> Vec<std::time::Duration> {
    let mut times = Vec::new();
    for query in queries {
        let txn = db.new_txn(true).await.unwrap();
        let mut view = txn.datastore().unwrap();
        let start = std::time::Instant::now();
        let found = index
            .search_where(&mut view, query, 10, None, &AdmitFew)
            .await
            .unwrap();
        times.push(start.elapsed());
        assert!(found.len() <= 10);
        drop(view);
        txn.force_discard().unwrap();
    }
    times.sort();
    times
}

/// The filtered fallback as it read before it checked the filter first: every
/// node's vector is filled in from its document, and the filter is asked after.
async fn time_fill_before_admit(
    db: &DB,
    collection: &db::collection::Collection,
    short_id: u32,
    queries: &[Vec<f32>],
) -> Vec<std::time::Duration> {
    use db::index::vector::engine::ann::Admit;
    use db::index::vector::store::{KvNodeStore, VectorNodeStore};
    let desc = collection.schema().indexes[0].clone();
    let mut times = Vec::new();
    for query in queries {
        let txn = db.new_txn(true).await.unwrap();
        let mut view = txn.datastore().unwrap();
        let start = std::time::Instant::now();
        {
            let store = KvNodeStore::new(&mut view, short_id, desc.id, LIVE_EPOCH)
                .reading_documents(VectorField::on(collection, &desc));
            let mut best = Vec::new();
            store
                .scan_nodes(usize::MAX, &mut |node| {
                    if AdmitFew.admits(node.id) {
                        best.push(
                            defra_core::vector::Metric::Cosine.distance_stored(query, &node.vector),
                        );
                    }
                    Ok(())
                })
                .await
                .unwrap();
            assert!(!best.is_empty());
        }
        times.push(start.elapsed());
        drop(view);
        txn.force_discard().unwrap();
    }
    times.sort();
    times
}

#[test]
#[ignore = "a measurement"]
fn filtered_fallback_latency() {
    workers::block_on(async {
        let dimensions: usize = env("DIMS").parse().unwrap_or(768);
        let documents: usize = env("DOCS").parse().unwrap_or(1_200);
        let rounds: usize = env("QUERIES").parse().unwrap_or(50);
        let dir = tempfile::tempdir().unwrap();
        let store = RegolithStore::open(dir.path()).unwrap();
        let db = Arc::new(DB::new(store).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), &sdl(dimensions))
            .await
            .unwrap();
        let collection = db.get_collection(COLLECTION_NAME).unwrap().unwrap();
        let version = Arc::new(collection.schema().clone());
        let short_id = version.resolved_root_id();
        let desc = collection.schema().indexes[0].clone();
        let (vectors, queries) = corpus(dimensions, documents, rounds);
        populate(&db, &version, &vectors).await;
        settle(&db).await;

        let index = VectorIndex::try_new(short_id, desc.clone())
            .unwrap()
            .over_collection(&collection);
        let _ = time_filtered(&db, &index, &queries[..5.min(rounds)]).await;
        let codes = time_filtered(&db, &index, &queries).await;
        let _ = time_fill_before_admit(&db, &collection, short_id, &queries[..5.min(rounds)]).await;
        let fill_first = time_fill_before_admit(&db, &collection, short_id, &queries).await;

        put_vectors_back(&db, &collection, short_id).await;
        let _ = time_filtered(&db, &index, &queries[..5.min(rounds)]).await;
        let in_nodes = time_filtered(&db, &index, &queries).await;
        println!(
            "FILTERED dims={dimensions} docs={documents} queries={rounds} admit=1/200: \
             codes-only admit-before-fill p50={:?} p95={:?} | \
             codes-only fill-before-admit (the scan before this change) p50={:?} p95={:?} | \
             vectors p50={:?} p95={:?}",
            percentile(&codes, 0.5),
            percentile(&codes, 0.95),
            percentile(&fill_first, 0.5),
            percentile(&fill_first, 0.95),
            percentile(&in_nodes, 0.5),
            percentile(&in_nodes, 0.95),
        );
    })
    .unwrap();
}

/// How many nodes of the index still hold a vector, counted from the stored
/// bytes.
async fn nodes_holding_a_vector(db: &Arc<DB>, collection_short_id: u32) -> u64 {
    let txn = db.new_txn(true).await.unwrap();
    let data = txn.datastore().unwrap();
    let (_, _, vector_bytes) = report(&data, collection_short_id).await;
    drop(data);
    txn.force_discard().unwrap();
    vector_bytes / (4 * 64)
}

async fn new_node(dir: &std::path::Path) -> (Arc<DB>, Arc<CollectionVersion>, u32) {
    let db = Arc::new(DB::new(RegolithStore::open(dir).unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), &sdl(64))
        .await
        .unwrap();
    let collection = db.get_collection(COLLECTION_NAME).unwrap().unwrap();
    let version = Arc::new(collection.schema().clone());
    let short_id = version.resolved_root_id();
    (db, version, short_id)
}

/// A node's own mutations, one request each, are what write most vectors: they
/// leave the same codes-only nodes a bulk load does, whether they train the
/// index or write after it was trained.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn autocommit_writes_before_and_after_training_hold_no_vector() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (db, version, short_id) = new_node(dir.path()).await;
        let mutator = db::AutoCommitMutator::new(Arc::clone(&db));
        let (vectors, _) = corpus(64, TRAIN_THRESHOLD as usize + 80, 0);
        // The first writes train the index, one request at a time.
        let (before, after) = vectors.split_at(TRAIN_THRESHOLD as usize + 20);
        let mut ids = Vec::new();
        for vector in before {
            let created = mutator
                .create(COLLECTION_NAME, document(&version, vector.clone()))
                .await
                .unwrap();
            ids.push(created.doc_id);
        }
        assert_eq!(
            nodes_holding_a_vector(&db, short_id).await,
            0,
            "training through autocommit creates left vectors in the nodes"
        );
        for vector in after {
            let created = mutator
                .create(COLLECTION_NAME, document(&version, vector.clone()))
                .await
                .unwrap();
            ids.push(created.doc_id);
        }
        let mut changed = document(&version, vectors[0].clone());
        changed.set_id(ids[5].clone());
        let mut fields = rapidhash::RapidHashSet::default();
        fields.insert("embedding".to_owned());
        mutator
            .update(COLLECTION_NAME, changed, fields)
            .await
            .unwrap();
        mutator.delete(COLLECTION_NAME, &ids[6]).await.unwrap();
        assert_eq!(
            nodes_holding_a_vector(&db, short_id).await,
            0,
            "creates, an update or a delete after training left vectors in the nodes"
        );
    })
    .unwrap();
}

/// The same after a bulk load trained the index: later single-request writes
/// add no vector to a node.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_codes_only")]
fn autocommit_creates_after_a_bulk_load_hold_no_vector() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (db, version, short_id) = new_node(dir.path()).await;
        let (vectors, _) = corpus(64, TRAIN_THRESHOLD as usize + 90, 0);
        let (bulk, later) = vectors.split_at(TRAIN_THRESHOLD as usize + 20);
        populate_in_one_transaction(&db, &version, bulk).await;
        assert_eq!(nodes_holding_a_vector(&db, short_id).await, 0);
        let mutator = db::AutoCommitMutator::new(Arc::clone(&db));
        for vector in later {
            mutator
                .create(COLLECTION_NAME, document(&version, vector.clone()))
                .await
                .unwrap();
        }
        assert_eq!(
            nodes_holding_a_vector(&db, short_id).await,
            0,
            "autocommit creates wrote vectors into nodes"
        );
    })
    .unwrap();
}

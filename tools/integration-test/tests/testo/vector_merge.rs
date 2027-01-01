//! A DiskANN index's background merge keeps every write it commits under a
//! byte budget, so a backlog of any size drains in rounds instead of one
//! write the storage engine refuses; and a merge that fails says so.

use regolith::sync::Mutex;
use std::io::Write;
use std::sync::Arc;

use db::index::vector::engine::diskann::codec::encode_log_entry;
use db::index::vector::index::{VectorIndex, LIVE_EPOCH};
use db::index::vector::store::{KvNodeStore, NodeId, VectorNodeStore};
use db::{DbOptions, DB};
use defra_core::RequestContext;
use document::NormalValue;
use integration_test::test_case::State;
use schema::IndexDescription;
use serde::Serialize;
use storage::index::CollectionIndex;
use storage::RegolithStore;
use testo::prelude::*;
use tracing_subscriber::util::SubscriberInitExt;

const SDL: &str = r#"type Item {
    embedding: [Float32!] @index(name: "embedding_idx", vector: {dimensions: 16, diskann: {metric: COSINE, R: 24, m: 8}})
}"#;

/// The first vectors an index holds train its quantizer; those after join
/// the pending log.
const TRAINED: usize = 1_024;
const PENDING: usize = 150;

/// What one merge may stage in these tests: a few dozen inserts' worth, so
/// the backlog takes several merges.
const BUDGET: u64 = 96 * 1024;

/// A deterministic vector for `id`, spread over the sphere well enough for a
/// graph to be built and for each vector to be the nearest to itself.
fn vector(id: u64) -> Vec<f32> {
    let mut state = id.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..16)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % 2_001) as f32 / 1_000.0 - 1.0
        })
        .collect()
}

struct Fixture {
    database: Arc<DB>,
    index: VectorIndex,
    desc: IndexDescription,
    coll_id: u32,
}

/// A database with an `Item` collection holding `TRAINED + pending` vectors:
/// the index trained on the first, the rest pending in its log.
async fn fixture(options: DbOptions, pending: usize) -> Fixture {
    let database =
        Arc::new(DB::with_options(RegolithStore::in_memory().unwrap(), options).unwrap());
    database
        .add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let collection = database.get_collection("Item").unwrap().unwrap();
    let coll_id = collection.schema().resolved_root_id();
    let desc = collection.schema().indexes[0].clone();
    let index = VectorIndex::try_new(coll_id, desc.clone()).unwrap();

    let txn = database.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        for id in 1..=(TRAINED + pending) as u64 {
            let values = [NormalValue::Float32Array(vector(id))];
            index.save(&mut data, id, &values).await.unwrap();
        }
    }
    txn.commit().await.unwrap();
    Fixture {
        database,
        index,
        desc,
        coll_id,
    }
}

/// The pending-log entries storage statistics count for the `Item`
/// collection, as their number and size, or `None` when the kind is not
/// listed, and the keys they could not attribute to any collection.
async fn pending_entries(database: &DB) -> (Option<(u64, u64)>, u64) {
    let stats = database.storage_stats(false).await.unwrap();
    let item = stats
        .collections
        .values()
        .find(|collection| collection.names == ["Item"])
        .expect("the Item collection");
    let pending = item
        .datastore_by_kind
        .get("vector_pending")
        .map(|counts| (counts.keys, counts.key_bytes + counts.value_bytes));
    (pending, stats.unattributed_datastore.keys)
}

async fn each_vector_is_found(fixture: &Fixture, ids: std::ops::RangeInclusive<u64>) {
    let txn = fixture.database.new_txn(true).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        for id in ids {
            let hits = fixture
                .index
                .search(&mut data, vector(id).as_slice(), 1, None)
                .await
                .unwrap();
            assert_eq!(hits[0].id, NodeId(id), "vector {id} is found");
        }
    }
    txn.discard().unwrap();
}

#[derive(Clone, Debug, Serialize)]
struct BacklogDrainsInRounds;

impl Action for BacklogDrainsInRounds {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(backlog_drains_in_rounds());
    }
}

async fn backlog_drains_in_rounds() {
    let options = DbOptions::new().with_vector_merge_budget(BUDGET);
    let fixture = fixture(options, PENDING).await;
    let total = (TRAINED + PENDING) as u64;
    let (full, _) = pending_entries(&fixture.database).await;
    let (keys, bytes) = full.expect("pending entries are counted");
    assert_eq!(keys, PENDING as u64);
    assert!(
        bytes > 8 * keys,
        "each entry holds an id and a code: {bytes}"
    );

    // One merge, on the budget the sweep would use.
    let bounded = VectorIndex::try_new(fixture.coll_id, fixture.desc.clone())
        .unwrap()
        .with_merge_budget(BUDGET);
    let snapshot = fixture.database.new_txn(true).await.unwrap();
    let plan = {
        let mut data = snapshot.datastore().unwrap();
        bounded.merge_plan(&mut data).await.unwrap()
    }
    .expect("the pending vectors are due");
    snapshot.discard().unwrap();
    assert_eq!(plan.pending.len(), PENDING);

    let txn = fixture.database.new_txn(false).await.unwrap();
    let outcome = {
        let mut data = txn.datastore().unwrap();
        bounded.merge(&mut data, plan).await.unwrap()
    };
    txn.commit().await.unwrap();
    assert!(!outcome.complete, "{PENDING} inserts fit {BUDGET} bytes");
    assert!(
        outcome.consumed > 0 && outcome.consumed < PENDING,
        "the merge linked {} of {PENDING}",
        outcome.consumed
    );
    assert!(outcome.staged_bytes <= BUDGET + 1024, "{outcome:?}");

    // It committed a consistent state: the entries it linked left the log,
    // the others stayed, and every vector is found.
    let (left, unattributed) = pending_entries(&fixture.database).await;
    assert_eq!(
        left.map(|(keys, _)| keys),
        Some((PENDING - outcome.consumed) as u64)
    );
    assert_eq!(unattributed, 0, "every stored key belongs to a collection");
    each_vector_is_found(&fixture, 1..=total).await;

    // The sweep carries on from there, merge after merge, until the log is
    // empty.
    fixture.database.rebuild_due_vector_indexes().await.unwrap();
    assert_eq!(
        pending_entries(&fixture.database).await.0,
        None,
        "the kind is absent once nothing is pending"
    );
    each_vector_is_found(&fixture, 1..=total).await;
}

#[test]
#[mantra_macros::req_test(
    "defra.index.vector.diskann_merge_bounded",
    "defra.storage_stats.vector_pending"
)]
fn a_backlog_over_the_merge_budget_drains_in_rounds() {
    testo::action::execute::<State, BacklogDrainsInRounds, BacklogDrainsInRounds>(
        State::default(),
        &[ActionInstance::Sync(BacklogDrainsInRounds)],
    );
}

#[derive(Clone, Debug, Serialize)]
struct SweepStopsAfterItsRounds;

impl Action for SweepStopsAfterItsRounds {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(sweep_stops_after_its_rounds());
    }
}

/// The rounds one sweep runs on an index, whatever each links.
const SWEEP_ROUNDS: usize = 512;

/// A budget under one insert makes every round link one vector, so a sweep
/// over more pending vectors than it may run rounds leaves the rest for the
/// next sweep, which finishes them.
async fn sweep_stops_after_its_rounds() {
    let pending = SWEEP_ROUNDS + 88;
    let options = DbOptions::new().with_vector_merge_budget(1);
    let fixture = fixture(options, pending).await;

    fixture.database.rebuild_due_vector_indexes().await.unwrap();
    assert_eq!(
        pending_entries(&fixture.database)
            .await
            .0
            .map(|(keys, _)| keys),
        Some(88),
        "a sweep runs {SWEEP_ROUNDS} rounds of one vector each"
    );

    fixture.database.rebuild_due_vector_indexes().await.unwrap();
    assert_eq!(pending_entries(&fixture.database).await.0, None);
    each_vector_is_found(&fixture, 1..=(TRAINED + pending) as u64).await;
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_sweep_runs_a_bounded_number_of_merges() {
    testo::action::execute::<State, SweepStopsAfterItsRounds, SweepStopsAfterItsRounds>(
        State::default(),
        &[ActionInstance::Sync(SweepStopsAfterItsRounds)],
    );
}

/// Collects what `tracing` events a thread emits, rendered as text.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .try_lock()
            .expect("one thread writes the capture")
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[derive(Clone, Debug, Serialize)]
struct FailedMergeIsVisible;

impl Action for FailedMergeIsVisible {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let captured = Captured::default();
        let guard = tracing_subscriber::fmt()
            .with_writer(captured.clone())
            .with_ansi(false)
            .with_max_level(tracing_subscriber::filter::LevelFilter::WARN)
            .finish()
            .set_default();
        let failures = state.block_on(failed_merge_is_visible());
        drop(guard);
        let log = String::from_utf8(
            captured
                .0
                .try_lock()
                .expect("one thread writes the capture")
                .clone(),
        )
        .unwrap();
        assert!(
            log.lines().any(|line| line.contains(" ERROR ")
                && line.contains("DiskANN merge failed")
                && line.contains(r#"collection="Item""#)
                && line.contains(r#"index="embedding_idx""#)),
            "the failure is logged at error: {log}"
        );
        assert!(failures >= 1, "the failure is counted");
    }
}

/// Plants a pending-log entry whose code has the wrong width, which no merge
/// can plan, and sweeps. Returns how many merge errors it counted.
async fn failed_merge_is_visible() -> u64 {
    let fixture = fixture(DbOptions::new(), 0).await;
    let txn = fixture.database.new_txn(false).await.unwrap();
    {
        let mut data = txn.datastore().unwrap();
        let mut store = KvNodeStore::new(&mut data, fixture.coll_id, fixture.desc.id, LIVE_EPOCH);
        store
            .append_pending_log(&encode_log_entry(NodeId(5_000), &[0, 1, 2]))
            .await
            .unwrap();
    }
    txn.commit().await.unwrap();

    let before = telemetry::vector_merge_error_count();
    fixture.database.rebuild_due_vector_indexes().await.unwrap();
    // The entry is still there: nothing merged, so the backlog is not
    // draining, which is what the error says.
    assert_eq!(
        pending_entries(&fixture.database)
            .await
            .0
            .map(|(keys, _)| keys),
        Some(1)
    );
    telemetry::vector_merge_error_count() - before
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_failed_diskann_merge_is_an_error_and_a_counted_failure() {
    testo::action::execute::<State, FailedMergeIsVisible, FailedMergeIsVisible>(
        State::default(),
        &[ActionInstance::Sync(FailedMergeIsVisible)],
    );
}

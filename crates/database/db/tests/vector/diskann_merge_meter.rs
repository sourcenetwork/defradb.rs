//! An independent meter of what each DiskANN merge round writes, framed and
//! de-duplicated per key the way regolith logs a transaction. The engine's
//! own count is what a round stops on; this is what the storage engine
//! would hold it to, and the two must agree that a round fits.

use std::collections::BTreeMap;

use crate::diskann_engine::{corpus, params, CORPUS, SEED};
use crate::diskann_streaming::fresh;
use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::DiskAnn;
use db::index::vector::store::{MemoryNodeStore, NodeId, VectorNodeStore};
use defra_core::vector::Metric;

type R<T> = db::index::error::Result<T>;

const BUDGET: u64 = 96 * 1024;

/// Bytes regolith puts in front of an aux key: the column family id (4),
/// the datastore namespace `d` (1), the epoch prefix with small ids (7),
/// the kind (1) and its separator (1).
const AUX_PREFIX: usize = 14;
/// A pending-log entry key: cf id (4), `d/vplog/1/1/0/row/` (18) and a
/// 20-digit position.
const LOG_KEY: usize = 4 + 18 + 20;

/// Records the last write of every key, framed as regolith logs it: a put is
/// key + value + 17 bytes, a delete key + 13. A key written twice in one
/// transaction is logged once, with its last value.
pub struct Metered {
    inner: MemoryNodeStore,
    writes: BTreeMap<Vec<u8>, u64>,
}

impl Metered {
    fn new() -> Self {
        Self {
            inner: MemoryNodeStore::new(),
            writes: BTreeMap::new(),
        }
    }

    fn reset(&mut self) {
        self.writes.clear();
    }

    /// What the writes since the last reset would log as one transaction.
    fn framed(&self) -> u64 {
        self.writes.values().sum()
    }

    fn log_deletes(&self) -> usize {
        self.writes.keys().filter(|key| key[0] == 0xFF).count()
    }

    fn aux_key(kind: u8, key: &[u8]) -> (Vec<u8>, usize) {
        let mut full = vec![kind];
        full.extend_from_slice(key);
        let len = AUX_PREFIX + key.len() - usize::from(key.is_empty());
        (full, len)
    }
}

#[async_trait::async_trait]
impl VectorNodeStore for Metered {
    async fn get_node(&self, id: NodeId) -> R<Option<db::index::vector::store::Node>> {
        self.inner.get_node(id).await
    }
    async fn put_node(&mut self, node: db::index::vector::store::Node) -> R<()> {
        self.inner.put_node(node).await
    }
    async fn get_meta(&self) -> R<Option<db::index::vector::store::Meta>> {
        self.inner.get_meta().await
    }
    async fn put_meta(&mut self, meta: db::index::vector::store::Meta) -> R<()> {
        self.inner.put_meta(meta).await
    }
    async fn scan_nodes(
        &self,
        limit: usize,
        visit: &mut dyn db::index::vector::store::IterateNodesCallback,
    ) -> R<bool> {
        self.inner.scan_nodes(limit, visit).await
    }
    async fn clear(&mut self) -> R<()> {
        self.inner.clear().await
    }
    async fn get_aux(&self, kind: u8, key: &[u8]) -> R<Option<bytes::Bytes>> {
        self.inner.get_aux(kind, key).await
    }
    async fn put_aux(&mut self, kind: u8, key: &[u8], value: &[u8]) -> R<()> {
        let (full, len) = Self::aux_key(kind, key);
        self.writes.insert(full, (17 + len + value.len()) as u64);
        self.inner.put_aux(kind, key, value).await
    }
    async fn write_aux_from_nodes(
        &mut self,
        kind: u8,
        encode: &mut dyn db::index::vector::store::WriteAuxFromNodesCallback,
    ) -> R<u64> {
        self.inner.write_aux_from_nodes(kind, encode).await
    }
    async fn delete_aux(&mut self, kind: u8, key: &[u8]) -> R<()> {
        let (full, len) = Self::aux_key(kind, key);
        self.writes.insert(full, (13 + len) as u64);
        self.inner.delete_aux(kind, key).await
    }
    async fn iterate_aux(
        &self,
        kind: u8,
        key_prefix: &[u8],
        visit: &mut dyn db::index::vector::store::IterateAuxCallback,
    ) -> R<()> {
        self.inner.iterate_aux(kind, key_prefix, visit).await
    }
    async fn iterate_aux_while(
        &self,
        kind: u8,
        key_prefix: &[u8],
        visit: &mut dyn db::index::vector::store::IterateAuxWhileCallback,
    ) -> R<()> {
        self.inner.iterate_aux_while(kind, key_prefix, visit).await
    }
    async fn pending_log_head(&self) -> R<u64> {
        self.inner.pending_log_head().await
    }
    async fn append_pending_log(&mut self, entry: &[u8]) -> R<()> {
        self.inner.append_pending_log(entry).await
    }
    async fn pending_log_entry(&self, position: u64) -> R<Option<bytes::Bytes>> {
        self.inner.pending_log_entry(position).await
    }
    async fn iterate_pending_log(
        &self,
        visit: &mut dyn db::index::vector::store::IteratePendingLogCallback,
    ) -> R<()> {
        self.inner.iterate_pending_log(visit).await
    }
    async fn truncate_pending_log(&mut self, from: u64, through: u64) -> R<()> {
        // regolith buffers one delete per position from..=through.
        for position in from.max(1)..=through {
            let mut key = vec![0xFF];
            key.extend_from_slice(&position.to_be_bytes());
            self.writes.insert(key, (13 + LOG_KEY) as u64);
        }
        self.inner.truncate_pending_log(from, through).await
    }
    async fn pending_log_tail(&self) -> R<Option<u64>> {
        self.inner.pending_log_tail().await
    }
}

async fn metered_index(
    resident: bool,
    extra: usize,
    hot_updates: usize,
    budget: u64,
) -> (DiskAnn<Metered>, usize) {
    let (vectors, _) = corpus();
    let base = CORPUS - extra;
    let params = db::index::vector::engine::diskann::DiskAnnParams {
        resident_codes: resident,
        ..params()
    };
    let mut index = DiskAnn::try_new(Metered::new(), Metric::Cosine, params, SEED).unwrap();
    for (i, vector) in vectors[..base].iter().enumerate() {
        index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
    }
    index.build().await.unwrap();
    let mut index = index.with_merge_budget(budget);
    // A hot vector: re-embedded many times before anything else lands.
    let hot = NodeId(base as u64 + 1);
    for i in 0..hot_updates {
        index.insert(hot, &fresh(0x407 + i as u64)).await.unwrap();
    }
    for (i, vector) in vectors[base..].iter().enumerate() {
        let id = NodeId((base + i) as u64 + 1);
        index.insert(id, vector).await.unwrap();
    }
    (index, base)
}

/// Runs rounds to exhaustion and returns, per round, (engine's own count,
/// independent framed count, truncation deletes, consumed).
async fn metered_rounds(index: &mut DiskAnn<Metered>) -> Vec<(u64, u64, usize, usize)> {
    let mut rounds = Vec::new();
    loop {
        let plan = index.merge_plan().await.unwrap();
        if plan.is_empty() {
            return rounds;
        }
        index.store_mut().reset();
        let outcome = index.merge(plan).await.unwrap();
        let store = index.store();
        rounds.push((
            outcome.staged_bytes,
            store.framed(),
            store.log_deletes(),
            outcome.consumed,
        ));
        assert!(rounds.len() < 1_000);
    }
}

/// The engine's own count is above what regolith would log for every round,
/// and the logged bytes stay within the budget, in both layouts.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn an_independent_meter_agrees_each_round_fits_its_budget() {
    workers::block_on(async {
        for resident in [false, true] {
            let (mut index, _) = metered_index(resident, 200, 0, BUDGET).await;
            let rounds = metered_rounds(&mut index).await;
            assert!(rounds.len() >= 2, "{rounds:?}");
            for (i, &(staged, framed, _, consumed)) in rounds.iter().enumerate() {
                assert!(
                    staged >= framed,
                    "resident={resident} round {i}: the engine counted {staged}, \
                     the storage engine would log {framed}"
                );
                assert!(
                    framed <= BUDGET + 1024 || consumed == 1,
                    "resident={resident} round {i} would log {framed} bytes against {BUDGET}"
                );
                assert!(
                    staged <= BUDGET || consumed == 1,
                    "resident={resident} round {i} counted {staged} bytes against {BUDGET}: \
                     the truncation was not set aside"
                );
            }
        }
    })
    .unwrap()
}

/// A vector re-embedded many times while pending has an entry per version,
/// and the round that links it truncates every one, a delete each. A plan
/// reads a bounded number of entries and the merge counts their deletes, so
/// every round still fits, and the entries a plan did not reach are
/// truncated by the rounds after it.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_re_embedded_vector_s_truncation_stays_in_the_budget() {
    workers::block_on(async {
        let (mut index, _) = metered_index(false, 200, 3_000, BUDGET).await;
        let rounds = metered_rounds(&mut index).await;
        let mut truncated = 0;
        for (i, &(staged, framed, deletes, consumed)) in rounds.iter().enumerate() {
            assert!(
                staged >= framed,
                "round {i}: the engine counted {staged}, the storage engine would log {framed}"
            );
            assert!(
                staged <= BUDGET || consumed == 1,
                "round {i} counted {staged} bytes against {BUDGET}: the truncation was not set aside"
            );
            assert!(
                framed <= BUDGET + 1024,
                "round {i} (linking {consumed}) would log {framed} bytes against {BUDGET}: \
                 {deletes} truncation deletes (engine counted {staged})"
            );
            truncated += deletes;
        }
        assert!(
            truncated >= 3_000,
            "only {truncated} entries were truncated"
        );
        assert!(
            rounds.len() > 2,
            "the first plan took all {truncated} entries"
        );
    })
    .unwrap()
}

/// A round sets aside the deletes that truncate the entries its plan read
/// before it links anything, so what it counts at the end is within the
/// budget whenever it linked more than the one vector it is forced to. A
/// vector re-embedded while pending at the head of the log makes those
/// deletes a large share of a small budget.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_round_sets_aside_the_truncation_it_ends_with() {
    workers::block_on(async {
        for (kib, hot_updates) in [(80, 150), (96, 180)] {
            let budget = kib * 1024;
            let (mut index, _) = metered_index(false, 190, hot_updates, budget).await;
            let rounds = metered_rounds(&mut index).await;
            for (i, &(staged, _, _, consumed)) in rounds.iter().enumerate() {
                assert!(
                    staged <= budget || consumed == 1,
                    "budget {budget}, round {i}: {consumed} vectors counted {staged} bytes"
                );
            }
        }
    })
    .unwrap()
}

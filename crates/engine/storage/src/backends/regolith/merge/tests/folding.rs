//! A head set only blind merges ever wrote (a policy log's heads, a
//! branchable collection's set): what compaction leaves of it, what a put of
//! its value does to the writers merging into it, and how the width of each
//! write weighs on a read. The timing probes are ignored; run them in release:
//! `cargo nextest run -p storage --cargo-profile release --run-ignored only
//! -E 'test(/folding::/)' --no-capture`.

use std::time::Instant;

use crate::corekv::{Reader, Store, Writer};
use crate::merge::head_set::{Set, Write};
use crate::RegolithStore;

const KEY: &[u8] = b"/acp/rel/p/heads";

fn name(n: u64) -> Vec<u8> {
    format!("op-{n:010}").into_bytes()
}

/// Merge `ops` writes, in rounds of `width`: each write adds its own name
/// and supersedes every name of the round before, as the creates of one
/// request do when they all name the heads read before it (`width` 1 is a
/// chain).
async fn pile(store: &RegolithStore, ops: u64, width: u64) {
    for n in 0..ops {
        let round = n / width;
        let mut write = Write::default();
        write.add(&name(n), round + 1);
        if round > 0 {
            for parent in (round - 1) * width..round * width {
                write.supersede(&name(parent));
            }
        }
        let mut txn = store.new_txn(false).await.unwrap();
        txn.merge(KEY, &write.operand()).await.unwrap();
        txn.commit().await.unwrap();
    }
}

/// The microseconds one unvalidated read of the set takes, and its live names.
async fn read_cost(store: &RegolithStore) -> (f64, usize) {
    let txn = store.new_txn(true).await.unwrap();
    let reads = 50;
    let mut live = 0;
    let start = Instant::now();
    for _ in 0..reads {
        let bytes = Reader::get_parts(txn.as_ref(), KEY, &[])
            .await
            .unwrap()
            .unwrap();
        live = Set::read(&bytes).unwrap().live().count();
    }
    (start.elapsed().as_secs_f64() * 1e6 / f64::from(reads), live)
}

fn compact(store: &RegolithStore) {
    let db = store.engine().db();
    db.flush().unwrap();
    db.compact_range(None, None).wait().unwrap();
}

/// Compaction folds a merged-only key's operands into one operand that still
/// carries every name ever written, so a read costs what the history does;
/// a put of the read value is the only thing that resets it.
#[test]
#[ignore = "a cost probe, run by hand in release"]
fn a_merged_only_set_costs_its_history_until_a_put() {
    workers::block_on(async {
        for ops in [1_000u64, 10_000, 40_000] {
            let store = RegolithStore::in_memory().unwrap();
            pile(&store, ops, 1).await;
            let (as_written, _) = read_cost(&store).await;
            compact(&store);
            let (compacted, live) = read_cost(&store).await;
            let txn = store.new_txn(true).await.unwrap();
            let value = Reader::get_parts(txn.as_ref(), KEY, &[])
                .await
                .unwrap()
                .unwrap();
            drop(txn);
            let mut txn = store.new_txn(false).await.unwrap();
            txn.set(KEY, &value).await.unwrap();
            txn.commit().await.unwrap();
            let (after_put, _) = read_cost(&store).await;
            compact(&store);
            let (put_compacted, _) = read_cost(&store).await;
            println!(
                "{ops:>6} merges, {live} live: read {as_written:>8.1} us as written, \
                 {compacted:>8.1} us compacted, {after_put:>6.1} us after a put, \
                 {put_compacted:>6.1} us after a put compacted"
            );
        }
    })
    .unwrap();
}

/// The same number of names, written as a chain or in rounds of 50: what
/// the width of each write adds to a read.
#[test]
#[ignore = "a cost probe, run by hand in release"]
fn the_width_of_each_write_and_a_read() {
    workers::block_on(async {
        for width in [1u64, 50, 200] {
            let store = RegolithStore::in_memory().unwrap();
            pile(&store, 10_000, width).await;
            let (as_written, live) = read_cost(&store).await;
            compact(&store);
            let (compacted, _) = read_cost(&store).await;
            println!(
                "10000 merges of width {width:>3}, {live:>3} live: read {as_written:>8.1} us \
                 as written, {compacted:>8.1} us compacted"
            );
        }
    })
    .unwrap();
}

/// At `DefraLevel` a put on the set replaces it: a writer whose transaction
/// began before the put landed and blind-merges into the set conflicts at
/// commit, and a put whose writer read the set validated conflicts with a
/// merge that landed after the read. A merge begun after the put commits.
#[test]
fn a_put_on_a_merged_set_makes_concurrent_merges_conflict() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        pile(&store, 3, 1).await;
        let mut operand = Write::default();
        operand.add(&name(100), 9);

        let mut merging = store.new_txn(false).await.unwrap();
        merging.merge(KEY, &operand.operand()).await.unwrap();
        let mut rewriting = store.new_txn(false).await.unwrap();
        let value = rewriting.get(KEY).await.unwrap().unwrap();
        rewriting.set(KEY, &value).await.unwrap();
        rewriting.commit().await.unwrap();
        let error = merging.commit().await.unwrap_err();
        assert!(
            matches!(error, crate::Error::TxnConflictDetails(_)),
            "a blind merge begun before a put conflicts: {error:?}"
        );

        let mut rewriting = store.new_txn(false).await.unwrap();
        let value = rewriting.get(KEY).await.unwrap().unwrap();
        let mut merging = store.new_txn(false).await.unwrap();
        merging.merge(KEY, &operand.operand()).await.unwrap();
        merging.commit().await.unwrap();
        rewriting.set(KEY, &value).await.unwrap();
        let error = rewriting.commit().await.unwrap_err();
        assert!(
            matches!(error, crate::Error::TxnConflictDetails(_)),
            "a validated rewrite conflicts with a merge after its read: {error:?}"
        );

        let mut merging = store.new_txn(false).await.unwrap();
        merging.merge(KEY, &operand.operand()).await.unwrap();
        merging.commit().await.unwrap();
    })
    .unwrap();
}

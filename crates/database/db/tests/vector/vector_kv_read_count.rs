//! A counting KV adapter counts each entry it reads, and nothing else: what an
//! execute explain reports as a vector search's `indexFetches`.

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU64, Ordering};

use db::index::vector::store::{KvNodeStore, Meta, Node, NodeId, VectorNodeStore};
use storage::corekv::Store;
use storage::RegolithStore;

const COLLECTION: u32 = 7;
const INDEX: u32 = 3;
const EPOCH: u32 = 0;

#[test]
fn every_read_counts_once_and_writes_do_not() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut txn = store.new_txn(false).await.unwrap();
        let reads = AtomicU64::new(0);
        let mut kv = KvNodeStore::new(&mut txn, COLLECTION, INDEX, EPOCH).counting_reads(&reads);

        for id in 1..=3u64 {
            kv.put_node(Node::new(NodeId(id), vec![1.0], 0))
                .await
                .unwrap();
        }
        kv.put_meta(Meta {
            entry_point: NodeId(1),
            top_layer: 0,
            live: 3,
            waste: 0,
            rebuilds: 0,
        })
        .await
        .unwrap();
        kv.put_aux(b's', b"a", b"1").await.unwrap();
        kv.put_aux(b's', b"b", b"2").await.unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 0, "writes are not reads");

        kv.get_node(NodeId(1)).await.unwrap();
        kv.get_node_advisory(NodeId(2)).await.unwrap();
        kv.get_node_for_links(NodeId(3)).await.unwrap();
        kv.get_meta().await.unwrap();
        kv.get_meta_advisory().await.unwrap();
        kv.get_aux(b's', b"a").await.unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 6, "one per point read");

        kv.iterate_nodes(&mut |_| Ok(())).await.unwrap();
        kv.iterate_aux(b's', b"", &mut |_, _| Ok(())).await.unwrap();
        assert_eq!(
            reads.load(Ordering::Relaxed),
            6 + 3 + 2,
            "one per entry a scan yields"
        );

        let written = kv
            .write_aux_from_nodes(b'x', &mut |node| {
                Ok((node.id.0.to_be_bytes().to_vec(), Vec::new()))
            })
            .await
            .unwrap();
        assert_eq!(written, 3);
        assert_eq!(
            reads.load(Ordering::Relaxed),
            6 + 3 + 2 + 3,
            "a rebuild scan counts every node it yields"
        );

        kv.clear().await.unwrap();
        assert_eq!(
            reads.load(Ordering::Relaxed),
            6 + 3 + 2 + 3 + 1 + 2 + 3 + 3,
            "clear counts every entry in the epoch it scans"
        );
    })
    .unwrap()
}

/// A scan that stops early counts each entry it yielded, up to the one it
/// stopped at, as a full scan does.
#[test]
fn a_stopping_scan_counts_each_entry_it_yields() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut txn = store.new_txn(false).await.unwrap();
        let reads = AtomicU64::new(0);
        let mut kv = KvNodeStore::new(&mut txn, COLLECTION, INDEX, EPOCH).counting_reads(&reads);
        for key in [b"a", b"b", b"c"] {
            kv.put_aux(b's', key, b"1").await.unwrap();
        }

        let mut seen = 0;
        kv.iterate_aux_while(b's', b"", &mut |_: &[u8], _: &[u8]| {
            seen += 1;
            Ok(if seen == 2 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            })
        })
        .await
        .unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 2);

        kv.iterate_aux_while(b's', b"", &mut |_: &[u8], _: &[u8]| {
            Ok(ControlFlow::Continue(()))
        })
        .await
        .unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 2 + 3);
    })
    .unwrap()
}

/// A scan budget counts tombstones, which still cost a read, before it scores
/// the live nodes that fit.
#[test]
fn bounded_scan_counts_tombstones_before_scoring_live_nodes() {
    workers::block_on(async {
        let store = RegolithStore::in_memory().unwrap();
        let mut txn = store.new_txn(false).await.unwrap();
        let reads = AtomicU64::new(0);
        let mut kv = KvNodeStore::new(&mut txn, COLLECTION, INDEX, EPOCH).counting_reads(&reads);
        for id in 1..=3 {
            let mut node = Node::new(NodeId(id), vec![1.0], 0);
            node.deleted = id == 1;
            kv.put_node(node).await.unwrap();
        }

        let mut visited = Vec::new();
        let exhausted = kv
            .scan_nodes(2, &mut |node| {
                visited.push(node.id);
                Ok(())
            })
            .await
            .unwrap();
        assert!(!exhausted);
        assert_eq!(visited, [NodeId(2)]);
        assert_eq!(reads.load(Ordering::Relaxed), 3);

        visited.clear();
        let exhausted = kv
            .scan_nodes(3, &mut |node| {
                visited.push(node.id);
                Ok(())
            })
            .await
            .unwrap();
        assert!(exhausted);
        assert_eq!(visited, [NodeId(2), NodeId(3)]);
    })
    .unwrap()
}

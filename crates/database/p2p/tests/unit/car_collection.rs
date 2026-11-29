use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use defra_core::{Block, CrdtDelta, DAGLink, LwwDeltaPayload};
use multihash_codetable::{Code, MultihashDigest};
use storage::RegolithStore;

use super::{
    collect_dag_blocks_from_roots, collect_exact_blocks, CAR_MAX_BLOCKS, CAR_MAX_REPLY_BYTES,
};

fn blockstore() -> DefraBlockstore<RegolithStore> {
    DefraBlockstore::new(Arc::new(RegolithStore::in_memory().unwrap()), true)
}

async fn put(store: &impl Blockstore, data: &[u8]) -> Cid {
    let cid = Cid::new_v1(0x71, Code::Sha2_256.digest(data));
    store.put(&cid, data).await.unwrap();
    cid
}

#[nuclei::test]
async fn oversized_block_does_not_hide_later_requested_blocks() {
    let store = blockstore();
    let oversized = put(&store, &vec![0; CAR_MAX_REPLY_BYTES + 1]).await;
    let small = put(&store, b"small").await;

    for recursive in [false, true] {
        let outcome = if recursive {
            collect_dag_blocks_from_roots(&store, &[oversized, small]).await
        } else {
            collect_exact_blocks(&store, &[oversized, small]).await
        }
        .unwrap();

        assert_eq!(outcome.blocks.len(), 1, "recursive={recursive}");
        assert_eq!(outcome.blocks[0].0, small);
        assert!(outcome.truncated_by_bytes);
        assert_eq!(
            outcome.oversized_blocks,
            vec![(oversized, CAR_MAX_REPLY_BYTES + 1)]
        );
        assert_eq!(outcome.blockstore_hits, 2);
        assert_eq!(outcome.blockstore_misses, 0);
    }
}

#[nuclei::test]
async fn aggregate_byte_limit_does_not_hide_smaller_blocks() {
    let store = blockstore();
    let large = put(&store, &vec![0; CAR_MAX_REPLY_BYTES - 5]).await;
    let deferred = put(&store, b"deferred").await;
    let small = put(&store, b"small").await;

    for recursive in [false, true] {
        let outcome = if recursive {
            collect_dag_blocks_from_roots(&store, &[large, deferred, small]).await
        } else {
            collect_exact_blocks(&store, &[large, deferred, small]).await
        }
        .unwrap();
        assert_eq!(outcome.blocks.len(), 2);
        assert_eq!(outcome.blocks[1].0, small);
        assert_eq!(
            outcome
                .blocks
                .iter()
                .map(|(_, data)| data.len())
                .sum::<usize>(),
            CAR_MAX_REPLY_BYTES
        );
        assert!(outcome.truncated_by_bytes);
        assert!(outcome.oversized_blocks.is_empty());
        assert_eq!(outcome.continuation_cids, vec![deferred]);

        let retry = collect_exact_blocks(&store, &[deferred]).await.unwrap();
        assert_eq!(retry.blocks[0].0, deferred);
        assert!(!retry.truncated());
    }
}

#[nuclei::test]
async fn single_block_at_byte_limit_is_served() {
    let store = blockstore();
    for size in [CAR_MAX_REPLY_BYTES - 1, CAR_MAX_REPLY_BYTES] {
        let cid = put(&store, &vec![0; size]).await;
        for recursive in [false, true] {
            let outcome = if recursive {
                collect_dag_blocks_from_roots(&store, &[cid]).await
            } else {
                collect_exact_blocks(&store, &[cid]).await
            }
            .unwrap();
            assert_eq!(outcome.blocks.len(), 1);
            assert_eq!(outcome.blocks[0].1.len(), size);
            assert!(!outcome.truncated());
            assert!(outcome.oversized_blocks.is_empty());
        }
    }
}

#[nuclei::test]
async fn missing_blocks_count_toward_work_limit_but_duplicates_do_not() {
    let store = blockstore();
    let last = put(&store, b"last").await;
    let mut roots = Vec::new();
    for i in 0..CAR_MAX_BLOCKS {
        let cid = Cid::new_v1(0x71, Code::Sha2_256.digest(&i.to_le_bytes()));
        roots.extend([cid, cid]);
    }
    roots.push(last);

    for recursive in [false, true] {
        let outcome = if recursive {
            collect_dag_blocks_from_roots(&store, &roots).await
        } else {
            collect_exact_blocks(&store, &roots).await
        }
        .unwrap();
        assert!(outcome.blocks.is_empty());
        assert_eq!(outcome.blockstore_misses, CAR_MAX_BLOCKS);
        assert_eq!(outcome.blockstore_hits, 0);
        assert!(outcome.truncated_by_blocks);
        assert!(!outcome.truncated_by_bytes);
        assert_eq!(outcome.continuation_cids, vec![last]);
    }

    roots.drain(..2);
    let outcome = collect_exact_blocks(&store, &roots).await.unwrap();
    assert_eq!(outcome.blocks[0].0, last);
    assert_eq!(outcome.blockstore_misses, CAR_MAX_BLOCKS - 1);
    assert!(!outcome.truncated());
}

#[nuclei::test]
async fn recursive_collection_keeps_sibling_and_its_descendants() {
    let store = blockstore();
    let oversized = put(&store, &vec![0; CAR_MAX_REPLY_BYTES + 1]).await;
    let leaf = put(&store, b"leaf").await;
    let child = linked_block(vec![DAGLink::new("leaf", leaf)]);
    let child = put(&store, &child).await;
    let root = linked_block(vec![
        DAGLink::new("oversized", oversized),
        DAGLink::new("child", child),
    ]);
    let root = put(&store, &root).await;

    let outcome = collect_dag_blocks_from_roots(&store, &[root])
        .await
        .unwrap();
    let cids: Vec<_> = outcome.blocks.iter().map(|(cid, _)| *cid).collect();
    assert_eq!(cids, vec![root, child, leaf]);
    assert!(outcome.truncated_by_bytes);
}

fn linked_block(links: Vec<DAGLink>) -> Vec<u8> {
    Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "value".to_owned(),
            priority: 1,
            collection_version_id: "version".to_owned(),
            data: Vec::new(),
        }),
        Vec::new(),
        links,
    )
    .to_dag_cbor()
    .unwrap()
}

struct SizeOnlyBlockstore(usize);

#[async_trait::async_trait]
impl Blockstore for SizeOnlyBlockstore {
    async fn get(&self, _: &Cid) -> blockstore::Result<Option<bytes::Bytes>> {
        panic!("block outside the response budget must not be read")
    }

    async fn get_size(&self, _: &Cid) -> blockstore::Result<Option<usize>> {
        Ok(Some(self.0))
    }

    async fn put(&self, _: &Cid, _: &[u8]) -> blockstore::Result<()> {
        unreachable!()
    }
    async fn put_many(&self, _: &[(&Cid, &[u8])]) -> blockstore::Result<()> {
        unreachable!()
    }
    async fn has(&self, _: &Cid) -> blockstore::Result<bool> {
        unreachable!()
    }
    async fn delete(&self, _: &Cid) -> blockstore::Result<()> {
        unreachable!()
    }
    async fn all_cids(&self) -> blockstore::Result<Vec<Cid>> {
        unreachable!()
    }
    fn hash_on_read(&self, _: bool) {
        unreachable!()
    }
    async fn is_merged(&self, _: &Cid) -> blockstore::Result<bool> {
        unreachable!()
    }
    async fn mark_as_merged(&self, _: &Cid) -> blockstore::Result<()> {
        unreachable!()
    }
    async fn get_unmerged(&self) -> blockstore::Result<Vec<Cid>> {
        unreachable!()
    }
}

#[nuclei::test]
async fn size_preflight_skips_payload_reads_outside_the_budget() {
    let cid = Cid::new_v1(0x71, Code::Sha2_256.digest(b"large"));
    let store = SizeOnlyBlockstore(usize::MAX);
    for recursive in [false, true] {
        let outcome = if recursive {
            collect_dag_blocks_from_roots(&store, &[cid]).await
        } else {
            collect_exact_blocks(&store, &[cid]).await
        }
        .unwrap();
        assert!(outcome.blocks.is_empty());
        assert_eq!(outcome.oversized_blocks, vec![(cid, usize::MAX)]);
        assert_eq!(outcome.blockstore_hits, 1);
        assert_eq!(outcome.blockstore_misses, 0);
    }

    let mut outcome = super::CarCollectOutcome::default();
    assert!(outcome
        .read_block(&SizeOnlyBlockstore(6), &cid, 5, true)
        .await
        .unwrap()
        .is_none());
    assert!(outcome.truncated_by_bytes);
    assert!(outcome.oversized_blocks.is_empty());
}

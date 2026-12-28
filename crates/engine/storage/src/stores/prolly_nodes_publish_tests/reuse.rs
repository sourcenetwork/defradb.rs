use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use prolly::{Hash, Item, Node, Store as _};
use rapidhash::{HashMapExt, RapidHashMap};

use super::{leaf, node_key, order_key, publish, roots_key, ProllyNodes, RegolithStore, TREE};
use crate::corekv::{engine_retry_options, Store};
use crate::stores::prolly_nodes::{ProllyTxn, ProllyTxnFuture, Publication};

fn item(key: u8, value: &[u8]) -> Item {
    Item {
        key: vec![key],
        value: value.to_vec(),
    }
}

fn branch(level: u8, children: &[&Node]) -> Node {
    Node {
        level,
        items: children
            .iter()
            .map(|child| item(child.last_key()[0], &child.hash().0))
            .collect(),
    }
}

#[derive(Default)]
struct PublicationTxn {
    stored: RapidHashMap<Vec<u8>, Bytes>,
    writes: RapidHashMap<Vec<u8>, Vec<u8>>,
    node_reads: AtomicUsize,
}

impl PublicationTxn {
    fn new(roots: &[Hash], nodes: &[&Node]) -> Self {
        let mut stored = RapidHashMap::new();
        stored.insert(
            roots_key(TREE),
            roots
                .iter()
                .flat_map(|root| root.0)
                .collect::<Vec<_>>()
                .into(),
        );
        for node in nodes {
            stored.insert(node_key(&node.hash()), node.encode().into());
        }
        Self {
            stored,
            ..Self::default()
        }
    }
}

impl ProllyTxn for PublicationTxn {
    fn read<'txn>(&'txn self, key: &'txn [u8]) -> ProllyTxnFuture<'txn, Option<Bytes>> {
        if key != roots_key(TREE) && key != order_key(TREE) {
            self.node_reads.fetch_add(1, Ordering::Relaxed);
        }
        let value = self.stored.get(key).cloned();
        Box::pin(async move { Ok(value) })
    }

    fn write<'txn>(
        &'txn mut self,
        key: &'txn [u8],
        value: &'txn [u8],
    ) -> ProllyTxnFuture<'txn, ()> {
        self.writes.insert(key.to_vec(), value.to_vec());
        Box::pin(async { Ok(()) })
    }

    fn remove<'txn>(&'txn mut self, key: &'txn [u8]) -> ProllyTxnFuture<'txn, ()> {
        self.writes.remove(key);
        Box::pin(async { Ok(()) })
    }
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.with_root")]
fn publication_skips_shared_subtrees_after_a_height_change() {
    workers::block_on(async {
        let shared_leaf = leaf();
        let shared = branch(1, &[&shared_leaf]);
        let path = branch(2, &[&shared]);
        let sibling_leaf = Node {
            level: 0,
            items: vec![item(b'z', b"unrelated")],
        };
        let sibling = branch(1, &[&sibling_leaf]);
        let sibling_parent = branch(2, &[&sibling]);
        let old = branch(3, &[&path, &sibling_parent]);
        let mut txn = PublicationTxn::new(
            &[old.hash(), sibling.hash()],
            &[
                &old,
                &path,
                &shared,
                &shared_leaf,
                &sibling_parent,
                &sibling,
                &sibling_leaf,
            ],
        );

        Publication {
            roots: vec![shared.hash(), sibling.hash()],
            key: roots_key(TREE),
            order: order_key(TREE),
            writes: Arc::default(),
            taken: 0,
            owner: 0,
        }
        .stage(&mut txn)
        .await
        .unwrap();

        // Read the replacement root for its upper key, then the two old
        // ancestors that prove it live. The unchanged root needs no lookup.
        assert_eq!(txn.node_reads.load(Ordering::Relaxed), 3);
        assert_eq!(
            txn.writes.len(),
            2,
            "the root list and its publication order"
        );
        assert_eq!(
            txn.writes[&roots_key(TREE)],
            [shared.hash().0, sibling.hash().0].concat()
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.keeps_live")]
fn publication_rewrites_a_stored_subtree_outside_the_live_roots() {
    workers::block_on(async {
        let live = leaf();
        let orphan_child = Node {
            level: 0,
            items: vec![item(b'z', b"orphan")],
        };
        let orphan = branch(1, &[&orphan_child]);
        let mut txn = PublicationTxn::new(&[live.hash()], &[&live, &orphan, &orphan_child]);

        Publication {
            roots: vec![live.hash(), orphan.hash()],
            key: roots_key(TREE),
            order: order_key(TREE),
            writes: Arc::default(),
            taken: 0,
            owner: 0,
        }
        .stage(&mut txn)
        .await
        .unwrap();

        assert_eq!(
            txn.writes.len(),
            4,
            "two nodes, the root list and its publication order"
        );
        assert_eq!(txn.writes[&node_key(&orphan.hash())], orphan.encode());
        assert_eq!(
            txn.writes[&node_key(&orphan_child.hash())],
            orphan_child.encode()
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.reclaim.keeps_live")]
fn publication_refuses_a_stored_subtree_with_a_missing_descendant() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut writer = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let live = Node {
            level: 0,
            items: vec![item(b'a', b"live tree")],
        };
        let live_hash = writer.put(live.clone()).await.unwrap();
        let child = leaf();
        let orphan = branch(1, &[&child]);
        let orphan_hash = orphan.hash();
        let child_hash = writer.put(child.clone()).await.unwrap();
        writer.put(orphan.clone()).await.unwrap();
        publish(&mut writer, &[live_hash, orphan_hash]).await;
        publish(&mut writer, &[live_hash]).await;

        // Sweep one key, starting at the child, so the orphan branch remains.
        let mut marks = super::mark(&store).await;
        let page = ProllyNodes::reclaim(&*store, &mut marks, Some(node_key(&child_hash)), 1)
            .await
            .unwrap();
        assert_eq!(page.deleted, 1);
        assert!(writer.get(&orphan_hash).await.unwrap().is_some());

        let error = writer
            .publish(TREE, &[live_hash, orphan_hash])
            .await
            .unwrap_err();
        assert!(matches!(error, crate::corekv::Error::Other(message)
            if message == prolly::Error::MissingNode(child_hash).to_string()));
        let read = store.new_txn(true).await.unwrap();
        assert_eq!(
            &read.get(&roots_key(TREE)).await.unwrap().unwrap()[..],
            &live_hash.0
        );
        read.discard();

        writer.put(child).await.unwrap();
        assert_eq!(
            writer.get(&live_hash).await.unwrap().as_deref(),
            Some(&live)
        );
        publish(&mut writer, &[live_hash, orphan_hash]).await;
        assert_eq!(super::sweep(&store).await.marked, 3);
    })
    .unwrap()
}

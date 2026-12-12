//! A publication staged in a caller's transaction.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use prolly::{tree::DEFAULT_TARGET, Store as _, Tree};

use super::{
    entries, entry, leaf, node_keys, publish, stored, sweep, tree_roots, ProllyNodes, TREE,
};
use crate::backends::RegolithStore;
use crate::corekv::{
    engine_retry_options, transact, RetryAttemptError, RetryAttemptFn, RetryAttemptFuture,
    RetryAttemptValue, RetryTxn,
};
use crate::stores::prolly_nodes::Publication;

/// A key of the caller's own, written beside a publication.
const CALLER_KEY: &[u8] = b"x/prolly-publish-test-caller";

async fn caller(store: &RegolithStore) -> Option<Vec<u8>> {
    let txn = crate::corekv::Store::new_txn(store, true).await.unwrap();
    let value = txn.get(CALLER_KEY).await.unwrap();
    txn.discard();
    value.map(|bytes| bytes.to_vec())
}

async fn stored_roots(store: &RegolithStore) -> Option<Vec<u8>> {
    tree_roots(store, TREE).await
}

/// A caller's attempt: stages `publication` beside a write of its own. With
/// `lose_first`, another publication commits during its first run, so that
/// run loses and the attempt runs again; with `abort`, the caller gives up.
struct StageWith {
    publication: Publication,
    store: Arc<RegolithStore>,
    lose_first: bool,
    abort: bool,
    runs: Arc<AtomicUsize>,
}

impl RetryAttemptFn for StageWith {
    fn run<'txn>(&'txn mut self, txn: &'txn mut dyn RetryTxn) -> RetryAttemptFuture<'txn> {
        Box::pin(async move {
            let run = self.runs.fetch_add(1, Ordering::SeqCst);
            self.publication.stage(txn).await?;
            txn.set(CALLER_KEY, b"written").await?;
            if self.lose_first && run == 0 {
                let mut other = ProllyNodes::new(Arc::clone(&self.store), engine_retry_options(5));
                let other_root = other.put(leaf()).await.unwrap();
                publish(&mut other, &[other_root]).await;
            }
            if self.abort {
                return Err(RetryAttemptError::Abort(Box::new("the caller gave up")));
            }
            Ok(Box::new(()) as RetryAttemptValue)
        })
    }
}

fn staged(
    store: &Arc<RegolithStore>,
    publication: &Publication,
    lose_first: bool,
    abort: bool,
) -> (Box<StageWith>, Arc<AtomicUsize>) {
    let runs = Arc::new(AtomicUsize::new(0));
    let attempt = Box::new(StageWith {
        publication: publication.clone(),
        store: Arc::clone(store),
        lose_first,
        abort,
        runs: Arc::clone(&runs),
    });
    (attempt, runs)
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.in_txn")]
fn a_publication_staged_in_a_callers_transaction_commits_with_its_writes() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut nodes = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let tree = Tree::build(&mut nodes, DEFAULT_TARGET, (0..2_000).map(entry))
            .await
            .unwrap();
        let root = tree.root().unwrap();
        let publication = nodes.publication(TREE, &[root]);
        let (attempt, runs) = staged(&store, &publication, true, false);

        transact::<_, ()>(&*store, engine_retry_options(5), None, attempt)
            .await
            .unwrap();
        assert_eq!(
            runs.load(Ordering::SeqCst),
            2,
            "the first run lost to another publication and staged again"
        );
        assert!(
            nodes.pending_bytes() > 0,
            "pending until the caller records the commit"
        );
        nodes.published(publication);
        assert_eq!(nodes.pending_bytes(), 0);
        assert_eq!(caller(&store).await, Some(b"written".to_vec()));
        assert_eq!(stored_roots(&store).await, Some(root.0.to_vec()));
        let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        assert_eq!(entries(&tree, &fresh).await.len(), 2_000);
        assert_eq!(
            sweep(&store).await.deleted,
            1,
            "only the leaf the replaced root named goes"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.in_txn")]
fn a_publication_staged_in_an_explicit_transaction_commits_with_it() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut nodes = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let tree = Tree::build(&mut nodes, DEFAULT_TARGET, (0..2_000).map(entry))
            .await
            .unwrap();
        let root = tree.root().unwrap();
        let publication = nodes.publication(TREE, &[root]);
        let mut txn = crate::corekv::Store::new_txn(&*store, false).await.unwrap();
        publication.stage(&mut *txn).await.unwrap();
        txn.set(CALLER_KEY, b"written").await.unwrap();
        assert!(
            node_keys(&store).await.is_empty(),
            "nothing before the commit"
        );
        assert_eq!(stored_roots(&store).await, None);

        txn.commit().await.unwrap();
        nodes.published(publication);
        assert_eq!(nodes.pending_bytes(), 0);
        assert_eq!(caller(&store).await, Some(b"written".to_vec()));
        assert_eq!(stored_roots(&store).await, Some(root.0.to_vec()));
        let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        assert_eq!(entries(&tree, &fresh).await.len(), 2_000);
        assert_eq!(sweep(&store).await.deleted, 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.per_tree")]
fn publications_of_two_trees_commit_side_by_side() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut first = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let mut second = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let first_root = first.put(leaf()).await.unwrap();
        let mut second_leaf = leaf();
        second_leaf.items[0].value = b"second tree".to_vec();
        let second_root = second.put(second_leaf).await.unwrap();

        let mut first_txn = crate::corekv::Store::new_txn(&*store, false).await.unwrap();
        let mut second_txn = crate::corekv::Store::new_txn(&*store, false).await.unwrap();
        first
            .publication(b"first", &[first_root])
            .stage(&mut *first_txn)
            .await
            .unwrap();
        second
            .publication(b"second", &[second_root])
            .stage(&mut *second_txn)
            .await
            .unwrap();
        first_txn.commit().await.unwrap();
        second_txn
            .commit()
            .await
            .expect("another tree's publication is no conflict");
        assert_eq!(
            tree_roots(&store, b"first").await,
            Some(first_root.0.to_vec())
        );
        assert_eq!(
            tree_roots(&store, b"second").await,
            Some(second_root.0.to_vec())
        );

        let mut replacement = leaf();
        replacement.items[0].value = b"replacement".to_vec();
        let replacement_root = first.put(replacement).await.unwrap();
        let mut replaced = crate::corekv::Store::new_txn(&*store, false).await.unwrap();
        let mut emptied = crate::corekv::Store::new_txn(&*store, false).await.unwrap();
        first
            .publication(b"first", &[replacement_root])
            .stage(&mut *replaced)
            .await
            .unwrap();
        first
            .publication(b"first", &[])
            .stage(&mut *emptied)
            .await
            .unwrap();
        replaced.commit().await.unwrap();
        assert!(
            emptied.commit().await.is_err(),
            "two publications of one tree side by side: the second loses"
        );
        assert_eq!(
            tree_roots(&store, b"first").await,
            Some(replacement_root.0.to_vec())
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.in_txn")]
fn a_publication_in_an_aborted_transaction_writes_nothing() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut nodes = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let tree = Tree::build(&mut nodes, DEFAULT_TARGET, (0..2_000).map(entry))
            .await
            .unwrap();
        let root = tree.root().unwrap();
        let pending = nodes.pending_bytes();
        let publication = nodes.publication(TREE, &[root]);
        let (attempt, _) = staged(&store, &publication, false, true);

        let error = transact::<_, ()>(&*store, engine_retry_options(5), None, attempt)
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_abort::<&str>().unwrap(),
            "the caller gave up"
        );
        drop(publication);
        assert!(node_keys(&store).await.is_empty(), "no node was stored");
        assert_eq!(stored_roots(&store).await, None);
        assert_eq!(caller(&store).await, None);
        assert_eq!(nodes.pending_bytes(), pending, "every node stays pending");

        nodes.publish(TREE, &[root]).await.unwrap();
        let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        assert_eq!(entries(&tree, &fresh).await.len(), 2_000);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.in_txn")]
fn a_node_put_after_the_publication_was_taken_stays_pending() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut nodes = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let first = leaf();
        let mut second = leaf();
        second.items[0].value = b"second".to_vec();
        let first_hash = nodes.put(first.clone()).await.unwrap();
        let publication = nodes.publication(TREE, &[first_hash]);
        let second_hash = nodes.put(second.clone()).await.unwrap();
        nodes.put(first.clone()).await.unwrap();
        let (attempt, _) = staged(&store, &publication, false, false);
        transact::<_, ()>(&*store, engine_retry_options(5), None, attempt)
            .await
            .unwrap();
        nodes.published(publication);

        assert_eq!(stored(&store, &first).await, Some(first.encode()));
        assert_eq!(stored(&store, &second).await, None);
        assert_eq!(
            nodes.pending_bytes(),
            first.encode().len() + second.encode().len(),
            "both were put after the publication was taken"
        );
        assert_eq!(
            nodes.get(&second_hash).await.unwrap().as_deref(),
            Some(&second)
        );

        nodes
            .publish(TREE, &[first_hash, second_hash])
            .await
            .unwrap();
        assert_eq!(nodes.pending_bytes(), 0);
        assert_eq!(stored(&store, &second).await, Some(second.encode()));
    })
    .unwrap()
}

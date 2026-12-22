//! A publication staged in a caller's transaction.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use prolly::{tree::DEFAULT_TARGET, Store as _, Tree};

use super::{
    entries, entry, leaf, node_keys, publish, stored, sweep, ProllyNodes, ORDER_KEY, ROOTS_KEY,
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
    let txn = crate::corekv::Store::new_txn(store, true).await.unwrap();
    let value = txn.get(ROOTS_KEY).await.unwrap();
    txn.discard();
    value.map(|bytes| bytes.to_vec())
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
                publish(&mut other, &[]).await;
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
        let publication = nodes.publication(&[root]);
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
        assert_eq!(sweep(&store).await.deleted, 0);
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
        let publication = nodes.publication(&[root]);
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
        let publication = nodes.publication(&[root]);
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

        nodes.publish(&[root]).await.unwrap();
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
        // A node no root names, put before the publication is taken and put
        // again after: the publication carries it, but the put after is newer.
        let mut unnamed = leaf();
        unnamed.items[0].value = b"unnamed".to_vec();
        let first_hash = nodes.put(first.clone()).await.unwrap();
        let unnamed_hash = nodes.put(unnamed.clone()).await.unwrap();
        let publication = nodes.publication(&[first_hash]);
        let second_hash = nodes.put(second.clone()).await.unwrap();
        nodes.put(first.clone()).await.unwrap();
        nodes.put(unnamed.clone()).await.unwrap();
        let (attempt, _) = staged(&store, &publication, false, false);
        transact::<_, ()>(&*store, engine_retry_options(5), None, attempt)
            .await
            .unwrap();
        nodes.published(publication);

        assert_eq!(stored(&store, &first).await, Some(first.encode()));
        assert_eq!(stored(&store, &second).await, None);
        assert_eq!(stored(&store, &unnamed).await, None, "no root names it");
        assert_eq!(
            nodes.pending_bytes(),
            first.encode().len() + second.encode().len() + unnamed.encode().len(),
            "each was put after the publication was taken"
        );
        assert_eq!(
            nodes.get(&second_hash).await.unwrap().as_deref(),
            Some(&second)
        );
        assert_eq!(
            nodes.get(&unnamed_hash).await.unwrap().as_deref(),
            Some(&unnamed),
            "a node the publication does not name stays readable"
        );

        nodes.publish(&[first_hash, second_hash]).await.unwrap();
        assert_eq!(nodes.pending_bytes(), 0);
        assert_eq!(stored(&store, &second).await, Some(second.encode()));
    })
    .unwrap()
}

/// A tree of 2,000 entries whose keys start at `from`.
async fn build(nodes: &mut ProllyNodes, from: u32) -> Tree {
    Tree::build(nodes, DEFAULT_TARGET, (from..from + 2_000).map(entry))
        .await
        .unwrap()
}

/// Commits `publication` in a caller's transaction, as its commit does.
async fn commit(
    store: &Arc<RegolithStore>,
    publication: &Publication,
) -> Result<(), RetryAttemptError> {
    let (attempt, _) = staged(store, publication, false, false);
    transact::<_, ()>(&**store, engine_retry_options(5), None, attempt).await
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.order")]
fn a_publication_taken_before_a_committed_one_cannot_put_its_roots_back() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut nodes = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let a = build(&mut nodes, 0).await;
        let older = nodes.publication(&[a.root().unwrap()]);
        let b = build(&mut nodes, 10_000).await;
        let newer = nodes.publication(&[a.root().unwrap(), b.root().unwrap()]);
        let both = [a.root().unwrap().0, b.root().unwrap().0].concat();

        commit(&store, &newer).await.unwrap();
        nodes.published(newer);
        let error = commit(&store, &older).await.unwrap_err();
        assert!(
            error
                .into_storage()
                .to_string()
                .contains("stale publication"),
            "the stale publication is refused, not retried into the list"
        );
        drop(older);

        assert_eq!(stored_roots(&store).await, Some(both));
        assert_eq!(
            sweep(&store).await.deleted,
            0,
            "no root's nodes are reclaimed"
        );
        let fresh = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        assert_eq!(entries(&b, &fresh).await.len(), 2_000);
        assert_eq!(entries(&a, &fresh).await.len(), 2_000);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.order")]
fn overlapping_publications_commit_in_the_order_they_were_taken() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut nodes = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let a = build(&mut nodes, 0).await;
        let older = nodes.publication(&[a.root().unwrap()]);
        let b = build(&mut nodes, 10_000).await;
        let newer = nodes.publication(&[a.root().unwrap(), b.root().unwrap()]);

        commit(&store, &older).await.unwrap();
        nodes.published(older);
        commit(&store, &newer).await.unwrap();
        nodes.published(newer);

        assert_eq!(
            stored_roots(&store).await,
            Some([a.root().unwrap().0, b.root().unwrap().0].concat())
        );
        assert_eq!(nodes.pending_bytes(), 0);
        assert_eq!(sweep(&store).await.deleted, 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.order")]
fn a_publication_of_another_handle_or_a_restart_replaces_the_list() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let mut first = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let a = build(&mut first, 0).await;
        // Generations run on: the first handle's third publication has put
        // generation 2.
        for _ in 0..3 {
            first.publish(&[a.root().unwrap()]).await.unwrap();
        }

        // A restarted owner begins again at generation 0 and still publishes.
        let mut restarted = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
        let b = build(&mut restarted, 10_000).await;
        restarted.publish(&[b.root().unwrap()]).await.unwrap();
        assert_eq!(
            stored_roots(&store).await,
            Some(b.root().unwrap().0.to_vec())
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.prolly.publish.order")]
fn a_stored_order_of_another_length_fails_the_publication() {
    workers::block_on(async {
        // One byte short, one over, and nothing like an order.
        for stored in [&[1u8; 23][..], &[1u8; 25][..], &[1u8][..]] {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let mut nodes = ProllyNodes::new(Arc::clone(&store), engine_retry_options(5));
            let tree = build(&mut nodes, 0).await;
            let mut txn = crate::corekv::Store::new_txn(&*store, false).await.unwrap();
            txn.set(ORDER_KEY, stored).await.unwrap();
            txn.commit().await.unwrap();

            let error = nodes.publish(&[tree.root().unwrap()]).await.unwrap_err();
            assert!(
                format!("{error:?}").contains("the stored publication order is malformed"),
                "{} bytes: {error:?}",
                stored.len()
            );
            assert_eq!(stored_roots(&store).await, None, "nothing was published");
            assert!(node_keys(&store).await.is_empty(), "no node was stored");
        }
    })
    .unwrap()
}

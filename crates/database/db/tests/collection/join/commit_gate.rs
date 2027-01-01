//! The commit of a transaction that joined on a remote answer: only the
//! commit that reads the answer again commits it. A commit that confirms
//! nothing refuses, and `QueryRunner::commit_txn_as` confirms.

use db::{DbCollectionProvider, LensedAutoCommitFetcher, TxnOwnership};
use query::txn::TransactionHandle;
use query::{QueryExecutor, QueryRunner};

use super::remote::{live, remote_node, Answer, Remote};
use super::*;

/// A transaction that joined [`LEDGER`] on the provider's first answer and
/// has not committed.
async fn told(
    script: &[Answer],
) -> (
    Arc<DB>,
    Arc<Remote>,
    Arc<DbTransactionRegistry>,
    TransactionHandle,
) {
    let (db, remote) = remote_node(script);
    let registry = Arc::new(
        DbTransactionRegistry::new(Arc::clone(&db)).with_ownership(TxnOwnership::Embedder),
    );
    let context = joining(BOB, ALICE);
    let handle = registry.begin_as(&context, false).await.unwrap();
    registry
        .add_collection(&context, handle.as_str(), LEDGER, IfExists::Refuse)
        .await
        .unwrap();
    (db, remote, registry, handle)
}

/// The executor a node commits through, on `registry` and the provider.
fn runner(db: &Arc<DB>, remote: &Arc<Remote>, registry: Arc<DbTransactionRegistry>) -> QueryRunner {
    QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(db)),
        DbCollectionProvider::new_arc(Arc::clone(db)),
        registry,
    )
    .with_acp(remote.clone())
}

#[derive(Debug, Clone, Copy)]
enum Unconfirming {
    Commit,
    CommitAs,
    CommitDetachedAs,
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_commit_that_confirms_nothing_refuses_a_transaction_told_a_remote_answer() {
    workers::block_on(async {
        let context = joining(BOB, ALICE);
        for entry in [
            Unconfirming::Commit,
            Unconfirming::CommitAs,
            Unconfirming::CommitDetachedAs,
        ] {
            let (db, remote, registry, handle) = told(&[live(ALICE)]).await;
            let refused = match entry {
                Unconfirming::Commit => registry.commit(&handle).await,
                Unconfirming::CommitAs => registry.commit_as(&context, &handle).await,
                Unconfirming::CommitDetachedAs => {
                    registry.commit_detached_as(&context, &handle).await
                }
            };
            let error = refused.unwrap_err();
            assert!(
                error.to_string().contains("owners unconfirmed"),
                "{entry:?}: {error}"
            );
            assert!(!has(&db, "Ledger"), "{entry:?}: nothing was committed");
            assert!(
                db.get_all_collection_versions().await.unwrap().is_empty(),
                "{entry:?}: nothing was stored"
            );
            assert_eq!(
                remote.observations.load(Ordering::SeqCst),
                1,
                "{entry:?}: the refusal reads nothing again"
            );
            assert_eq!(remote.writes.load(Ordering::SeqCst), 0, "{entry:?}");
            // The refused transaction is over: no later commit finds it.
            let again = registry.commit_confirmed_as(&context, &handle, Vec::new());
            assert!(again.await.is_err(), "{entry:?}");
            assert!(!has(&db, "Ledger"), "{entry:?}");
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn the_runners_commit_reads_a_remote_answer_again_and_commits_on_the_same_one() {
    workers::block_on(async {
        let context = joining(BOB, ALICE);
        let (db, remote, registry, handle) = told(&[live(ALICE)]).await;
        let runner = runner(&db, &remote, registry);
        assert!(!has(&db, "Ledger"));
        runner.commit_txn_as(&context, &handle).await.unwrap();
        assert!(has(&db, "Ledger"));
        assert_eq!(
            remote.observations.load(Ordering::SeqCst),
            2,
            "one read in the statement, one at the commit"
        );
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn the_runners_commit_fails_on_an_answer_that_changed_or_was_not_given() {
    workers::block_on(async {
        let context = joining(BOB, ALICE);

        // Given away after the statement: the commit fails, nothing is added.
        let (db, remote, registry, handle) = told(&[live(ALICE), live(MALLORY)]).await;
        let error = runner(&db, &remote, registry)
            .commit_txn_as(&context, &handle)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("owner changed"), "{error}");
        assert!(!has(&db, "Ledger"));
        assert_eq!(remote.observations.load(Ordering::SeqCst), 2);
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);

        // A provider that does not answer the commit: nothing is committed,
        // and the transaction is kept for another commit.
        let (db, remote, registry, handle) = told(&[live(ALICE), Answer::Unavailable]).await;
        let runner = runner(&db, &remote, registry);
        let error = runner.commit_txn_as(&context, &handle).await.unwrap_err();
        assert!(
            error.to_string().contains("ACP provider unavailable"),
            "{error}"
        );
        assert!(!has(&db, "Ledger"));
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
        runner.discard_txn_as(&context, &handle).await.unwrap();
        assert!(!has(&db, "Ledger"));
    })
    .unwrap()
}

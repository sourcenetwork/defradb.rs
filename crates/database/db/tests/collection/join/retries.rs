//! The provider rounds of a remote autocommit join: the first reading and
//! its confirmation are no retry, and a confirmation serves one attempt, so
//! an attempt that runs again has every answer read once more.

use db::DbOptions;

use super::remote::{live, remote_on, Answer};
use super::*;
use crate::if_missing::race::{racing_with, Other};

const NOTES: &str = "type Notes { text: String }";

fn without_retries() -> Arc<DB> {
    let options = DbOptions::default().with_max_txn_retries(0);
    Arc::new(DB::with_options(RegolithStore::in_memory().unwrap(), options).unwrap())
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_remote_join_needs_no_retry_budget_on_a_stable_provider() {
    workers::block_on(async {
        let db = without_retries();
        let remote = remote_on(&db, &[live(ALICE)]);
        let joined = db
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap();
        assert_eq!(joined.len(), 1);
        assert!(has(&db, "Ledger"));
        assert_eq!(remote.observations.load(Ordering::SeqCst), 2);

        // An explicit transaction's statement reads once, with no budget too.
        let db = without_retries();
        let remote = remote_on(&db, &[live(ALICE)]);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let context = joining(BOB, ALICE);
        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .add_collection(&context, handle.as_str(), LEDGER, IfExists::Refuse)
            .await
            .unwrap();
        assert_eq!(remote.observations.load(Ordering::SeqCst), 1);
        registry.discard_as(&context, &handle).await.unwrap();
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn an_answer_that_changes_is_a_retry_and_is_refused_without_a_budget() {
    workers::block_on(async {
        // Routed to another home after the first reading: the reading at the
        // new home is a third round, which no retry budget allows.
        let at = |home: &'static str| Answer::Holds {
            state: DocumentRegistration::Live,
            owner: Some(ALICE),
            home,
        };
        let db = without_retries();
        let remote = remote_on(&db, &[at("h1"), at("h2")]);
        let error = db
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();
        assert!(
            matches!(join_refusal(error), JoinCollectionError::Unsettled),
            "the budget is spent"
        );
        assert!(!has(&db, "Ledger"));
        assert_eq!(remote.observations.load(Ordering::SeqCst), 2);
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_lost_commit_has_the_answer_read_again_and_a_transfer_since_refuses_the_join() {
    workers::block_on(async {
        // Read, confirmed, and then the attempt loses its commit to another
        // add. The object is given away before the attempt runs again: the
        // confirmation the lost attempt held is not used a second time.
        let (db, script) = racing_with(DbOptions::default());
        let remote = remote_on(&db, &[live(ALICE), live(ALICE), live(MALLORY)]);
        script.while_staging.push(Vec::new());
        script.while_staging.push(Vec::new());
        script.while_staging.push(vec![Other::Add(NOTES)]);

        let error = db
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();

        assert!(script.while_staging.is_empty(), "the other add committed");
        assert!(has(&db, "Notes"), "the commit that won");
        assert_eq!(error.to_string(), not_verified("Ledger", ALICE));
        assert!(!has(&db, "Ledger"));
        assert_eq!(
            remote.observations.load(Ordering::SeqCst),
            3,
            "read, confirmed, and read again after the lost commit"
        );
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_lost_commit_is_confirmed_again_and_joins_on_the_same_answer() {
    workers::block_on(async {
        let (db, script) = racing_with(DbOptions::default());
        let remote = remote_on(&db, &[live(ALICE)]);
        script.while_staging.push(Vec::new());
        script.while_staging.push(Vec::new());
        script.while_staging.push(vec![Other::Add(NOTES)]);

        db.add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap();

        assert!(has(&db, "Ledger") && has(&db, "Notes"));
        assert_eq!(
            remote.observations.load(Ordering::SeqCst),
            3,
            "the confirmation of the lost attempt is not the next one's"
        );
        assert_eq!(remote.writes.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}

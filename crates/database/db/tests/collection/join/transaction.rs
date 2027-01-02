//! A join in an explicit transaction on Local ACP: verified in its
//! statement, on reads the commit validates.

use super::*;

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_join_in_a_transaction_is_verified_in_its_statement_and_rolls_back_cleanly() {
    workers::block_on(async {
        let (db, acp, id) = node_with_ledger_owned_by(ALICE).await;
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let (right, wrong) = (joining(BOB, ALICE), joining(BOB, MALLORY));

        // A refused statement fails before it returns and leaves nothing.
        let handle = registry.begin_as(&right, false).await.unwrap();
        let error = registry
            .add_collection(&wrong, handle.as_str(), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), not_verified("Ledger", MALLORY));
        let seen = registry
            .get_collections_in_txn_as(&right, handle.as_str())
            .await
            .unwrap();
        assert!(seen.is_empty(), "the refused statement staged nothing");

        // The same transaction then joins under the right owner.
        let joined = registry
            .add_collection(&right, handle.as_str(), LEDGER, IfExists::Refuse)
            .await
            .unwrap();
        assert_eq!(joined[0].collection_id, id);
        assert!(
            !has(&db, "Ledger"),
            "nothing is published before the commit"
        );
        registry.discard_as(&right, &handle).await.unwrap();
        assert!(!has(&db, "Ledger"), "a rollback leaves nothing");

        let handle = registry.begin_as(&right, false).await.unwrap();
        registry
            .add_collection(&right, handle.as_str(), LEDGER, IfExists::Refuse)
            .await
            .unwrap();
        registry.commit_as(&right, &handle).await.unwrap();
        assert!(has(&db, "Ledger"));
        assert_eq!(owner_of(acp.as_ref(), &id).await.as_deref(), Some(ALICE));
        assert!(!reads(acp.as_ref(), BOB, &id).await);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn an_archive_that_commits_first_fails_the_joining_transaction() {
    workers::block_on(async {
        let (db, acp, id) = node_with_ledger_owned_by(ALICE).await;
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let context = joining(BOB, ALICE);
        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .add_collection(&context, handle.as_str(), LEDGER, IfExists::Refuse)
            .await
            .unwrap();

        // The decision was read in the transaction: what it read changes.
        acp.unregister_doc_object(POLICY, RESOURCE, &id)
            .await
            .unwrap();

        let error = registry.commit_as(&context, &handle).await.unwrap_err();
        assert!(
            error.to_string().to_lowercase().contains("conflict"),
            "{error}"
        );
        assert!(!has(&db, "Ledger"));
    })
    .unwrap()
}

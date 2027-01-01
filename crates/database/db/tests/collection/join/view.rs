//! A join is verified only where a collection is added: a view asked for
//! under one is refused, and an ordinary view is still registered.

use super::*;

const LEDGER_VIEW: &str =
    r#"type LedgerView @branchable @policy(id: "p1", resource: "ledger") { entry: String }"#;

async fn add_view(
    db: &Arc<DB>,
    context: &RequestContext,
) -> db::Result<Vec<schema::CollectionVersion>> {
    DbTransactionRegistry::new(Arc::clone(db))
        .add_view(
            context,
            "Ledger { entry }",
            LEDGER_VIEW,
            None,
            query::QueryLimits::default(),
        )
        .await
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_view_is_never_made_under_a_join_and_is_registered_without_one() {
    workers::block_on(async {
        let (db, acp, _id) = node_with_ledger_owned_by(ALICE).await;
        db.add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap();

        let error = add_view(&db, &joining(BOB, ALICE)).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "a view cannot join an existing collection: a join is made by adding the collection"
        );
        assert!(!has(&db, "LedgerView"), "no unregistered view is left");

        // The same view without the join mode registers its object.
        let view = add_view(&db, &acting_as(BOB)).await.unwrap().remove(0);
        assert!(has(&db, "LedgerView"));
        assert_eq!(
            owner_of(acp.as_ref(), &view.collection_id).await.as_deref(),
            Some(BOB),
            "the view's object is registered to its creator"
        );
    })
    .unwrap()
}

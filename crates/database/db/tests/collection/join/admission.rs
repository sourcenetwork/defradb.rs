//! What a join needs before anything is read: one owner, an identity,
//! document access control, and collections that have an object to join.

use super::*;

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_join_needs_one_owner_an_identity_and_document_access_control() {
    workers::block_on(async {
        let (db, _acp, _id) = node_with_ledger_owned_by(ALICE).await;
        let refused = |context: RequestContext| {
            let db = Arc::clone(&db);
            async move {
                db.add_collection_with(&context, LEDGER, IfExists::Refuse)
                    .await
                    .unwrap_err()
                    .to_string()
            }
        };
        assert_eq!(
            refused(joining(BOB, "")).await,
            "joining an existing collection requires the DID of its owner"
        );
        assert_eq!(
            refused(joining(BOB, "*")).await,
            "joining an existing collection requires one owner DID, not a wildcard"
        );
        assert!(refused(joining(BOB, "alice"))
            .await
            .starts_with("joining an existing collection requires the DID of its owner: "));
        let anonymous = RequestContext::default().with_collection_registration(
            CollectionRegistration::JoinExisting {
                expected_owner: ALICE.to_owned(),
            },
        );
        assert_eq!(
            refused(anonymous).await,
            "joining an existing collection requires an identity"
        );
        assert!(!has(&db, "Ledger"));

        let plain = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let error = plain
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "joining an existing collection requires document access control"
        );
        assert!(!has(&plain, "Ledger"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn every_declared_collection_must_be_branchable_under_a_policy() {
    workers::block_on(async {
        let (db, acp, id) = node_with_ledger_owned_by(ALICE).await;
        let cases = [
            (
                r#"type Plain @policy(id: "p1", resource: "ledger") { entry: String }"#.to_owned(),
                "Plain",
            ),
            ("type Open @branchable { entry: String }".to_owned(), "Open"),
            // One plain collection beside a joinable one fails them both.
            (format!("{LEDGER} type Notes {{ text: String }}"), "Notes"),
        ];
        for (sdl, name) in cases {
            let error = db
                .add_collection_with(&joining(BOB, ALICE), &sdl, IfExists::Refuse)
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "joining an existing collection requires @branchable and @policy. Name: {name}"
                ),
                "{sdl}"
            );
            assert!(db.list_collections().unwrap().is_empty(), "{sdl}");
        }
        assert_eq!(owner_of(acp.as_ref(), &id).await.as_deref(), Some(ALICE));
    })
    .unwrap()
}

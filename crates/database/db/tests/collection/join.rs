//! Joining a branchable collection another identity owns, without
//! registering it: `defra.acp.branchable.join_existing`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use acp::{DocumentACP, DocumentPermission, DocumentRegistration, Identity};
use async_trait::async_trait;
use db::{AddCollectionError, DbTransactionRegistry, JoinCollectionError, DB};
use defra_core::{CollectionRegistration, RequestContext};
use identity::Did;
use query::txn::TransactionRegistry;
use schema::IfExists;
use storage::RegolithStore;

mod remote;

const ALICE: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const BOB: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
const MALLORY: &str = "did:key:z6MkjchhfUsD6mmvni8mCdXHw216Xrm9bQe2mBH1P5RDjVJG";
const POLICY: &str = "p1";
const RESOURCE: &str = "ledger";
const LEDGER: &str =
    r#"type Ledger @branchable @policy(id: "p1", resource: "ledger") { entry: String }"#;
const JOURNAL: &str =
    r#"type Journal @branchable @policy(id: "p1", resource: "ledger") { line: String }"#;

fn did(raw: &str) -> Did {
    Did::new(raw).unwrap()
}

fn acting_as(caller: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(caller.to_owned()))
}

/// `caller` joining what `owner` owns.
fn joining(caller: &str, owner: &str) -> RequestContext {
    acting_as(caller).with_collection_registration(CollectionRegistration::JoinExisting {
        expected_owner: owner.to_owned(),
    })
}

/// The collection ID `sdl` gives its one collection, on any node.
async fn collection_id(sdl: &str) -> String {
    let scratch = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    scratch
        .add_collection(&RequestContext::default(), sdl)
        .await
        .unwrap()
        .remove(0)
        .collection_id
}

/// A node on Local ACP, which joins the transaction that adds a collection.
fn local_node() -> (Arc<DB>, Arc<dyn DocumentACP>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
        acp::PersistentZanzibarStore::from_store(store),
    )));
    db.set_document_acp(acp.clone());
    (db, acp)
}

/// A Local ACP node where `owner` holds the collection object of [`LEDGER`].
async fn node_with_ledger_owned_by(owner: &str) -> (Arc<DB>, Arc<dyn DocumentACP>, String) {
    let (db, acp) = local_node();
    let id = collection_id(LEDGER).await;
    acp.register_object(&did(owner), POLICY, RESOURCE, &id)
        .await
        .unwrap();
    (db, acp, id)
}

fn join_refusal(error: db::Error) -> JoinCollectionError {
    match error {
        db::Error::AddCollection(AddCollectionError::Join(refused)) => refused,
        other => panic!("expected a join refusal, got {other:?}"),
    }
}

fn not_verified(name: &str, owner: &str) -> String {
    format!(
        "cannot join collection {name}: no live collection object owned by {owner} under policy {POLICY}, resource {RESOURCE}"
    )
}

async fn owner_of(acp: &dyn DocumentACP, id: &str) -> Option<String> {
    acp.get_doc_owner(POLICY, RESOURCE, id)
        .await
        .unwrap()
        .map(|owner| owner.to_string())
}

async fn reads(acp: &dyn DocumentACP, actor: &str, id: &str) -> bool {
    acp.check_doc_access(
        &Identity::Authenticated(did(actor)),
        DocumentPermission::Read,
        POLICY,
        RESOURCE,
        id,
    )
    .await
    .unwrap()
}

fn has(db: &DB, name: &str) -> bool {
    db.get_collection(name).unwrap().is_some()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_join_under_the_expected_owner_adds_the_collection_and_writes_nothing() {
    workers::block_on(async {
        let (db, acp, id) = node_with_ledger_owned_by(ALICE).await;
        let before = acp
            .list_relationships(&did(ALICE), POLICY, RESOURCE, &id)
            .await
            .unwrap();

        let joined = db
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap();

        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].collection_id, id);
        assert!(has(&db, "Ledger"));
        assert_eq!(owner_of(acp.as_ref(), &id).await.as_deref(), Some(ALICE));
        assert_eq!(
            acp.list_relationships(&did(ALICE), POLICY, RESOURCE, &id)
                .await
                .unwrap(),
            before,
            "a join writes no owner and no relationship"
        );
        assert!(reads(acp.as_ref(), ALICE, &id).await);
        assert!(
            !reads(acp.as_ref(), BOB, &id).await,
            "a join grants the joiner nothing on the collection object"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_join_under_another_owner_fails_and_adds_nothing() {
    workers::block_on(async {
        let (db, acp, id) = node_with_ledger_owned_by(MALLORY).await;
        let error = db
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), not_verified("Ledger", ALICE));
        assert!(
            !error.to_string().contains(MALLORY),
            "the refusal names only what the caller sent"
        );
        assert!(matches!(
            join_refusal(error),
            JoinCollectionError::NotVerified { .. }
        ));
        assert!(!has(&db, "Ledger"));
        assert_eq!(owner_of(acp.as_ref(), &id).await.as_deref(), Some(MALLORY));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_join_of_an_unregistered_object_fails_the_same_and_registers_nothing() {
    workers::block_on(async {
        let (db, acp) = local_node();
        let id = collection_id(LEDGER).await;
        assert_eq!(
            acp.document_registration(POLICY, RESOURCE, &id)
                .await
                .unwrap(),
            DocumentRegistration::Public
        );
        let error = db
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), not_verified("Ledger", ALICE));
        assert!(!has(&db, "Ledger"));
        assert!(
            !acp.is_doc_registered(POLICY, RESOURCE, &id).await.unwrap(),
            "a join never registers"
        );
    })
    .unwrap()
}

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

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_join_of_several_collections_is_all_or_nothing() {
    workers::block_on(async {
        let (db, acp, _id) = node_with_ledger_owned_by(ALICE).await;
        let journal = collection_id(JOURNAL).await;
        let both = format!("{LEDGER} {JOURNAL}");

        // Only one of the two is registered: neither is added.
        let error = db
            .add_collection_with(&joining(BOB, ALICE), &both, IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), not_verified("Journal", ALICE));
        assert!(db.list_collections().unwrap().is_empty());

        acp.register_object(&did(ALICE), POLICY, RESOURCE, &journal)
            .await
            .unwrap();
        let joined = db
            .add_collection_with(&joining(BOB, ALICE), &both, IfExists::Refuse)
            .await
            .unwrap();
        assert_eq!(joined.len(), 2);
        assert!(has(&db, "Ledger") && has(&db, "Journal"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_kept_collection_is_verified_against_the_owner_too() {
    workers::block_on(async {
        let (db, acp, id) = node_with_ledger_owned_by(ALICE).await;
        db.add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap();

        // Without `if-missing` a collection of the same name is refused.
        let error = db
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "collection already exists. Name: Ledger");

        // Kept under the owner it has.
        let kept = db
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::KeepSame)
            .await
            .unwrap();
        assert_eq!(kept[0].collection_id, id);

        // Never skipped: the wrong owner fails the kept collection.
        let error = db
            .add_collection_with(&joining(BOB, MALLORY), LEDGER, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), not_verified("Ledger", MALLORY));

        // And with it a new collection declared beside it.
        acp.register_object(
            &did(MALLORY),
            POLICY,
            RESOURCE,
            &collection_id(JOURNAL).await,
        )
        .await
        .unwrap();
        let error = db
            .add_collection_with(
                &joining(BOB, MALLORY),
                &format!("{LEDGER} {JOURNAL}"),
                IfExists::KeepSame,
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), not_verified("Ledger", MALLORY));
        assert!(!has(&db, "Journal"));

        // An object archived since fails the kept collection as well.
        acp.unregister_doc_object(POLICY, RESOURCE, &id)
            .await
            .unwrap();
        let error = db
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), not_verified("Ledger", ALICE));
        assert_eq!(
            owner_of(acp.as_ref(), &id).await,
            None,
            "ownership is never rewritten"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn the_default_mode_still_refuses_another_owners_collection() {
    workers::block_on(async {
        let (db, acp, id) = node_with_ledger_owned_by(ALICE).await;
        let error = db
            .add_collection_with(&acting_as(BOB), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "acp error: document already registered: collection object '{id}' under resource '{RESOURCE}' is already registered to a different owner (expected {BOB}, found {ALICE})"
            )
        );
        assert!(!has(&db, "Ledger"));
        assert_eq!(owner_of(acp.as_ref(), &id).await.as_deref(), Some(ALICE));

        // The owner itself adds it without a write, as before.
        db.add_collection_with(&acting_as(ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap();
        assert!(has(&db, "Ledger"));
    })
    .unwrap()
}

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

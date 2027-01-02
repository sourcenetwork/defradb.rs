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

mod admission;
mod commit_gate;
mod remote;
mod retries;
mod transaction;
mod view;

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

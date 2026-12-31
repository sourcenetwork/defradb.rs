//! Tests for collection_acp module.

use acp::AcpStore;
use acp::DocumentACP;
use acp::DocumentPermission;
use acp::Identity;
use acp::LocalDocumentACP;
use acp::MemoryAcpStore;
use acp::RelationTuple;
use acp::UPDATER_RELATION;
use db::collection::acp::block_unsafe_policy_transition;
use db::collection::acp::check_doc_permission;
use db::collection::acp::check_policy_transition;
use db::collection::acp::register_collection_if_needed;
use db::collection::acp::register_doc_if_needed;
use db::collection::acp::warn_on_unsafe_policy_transition;
use db::collection::acp::AcpContext;
use db::{AutoCommitMutator, DbDocMutator, DB};
use document::Document;
use identity::Did;
use query::DocMutator;
use schema::CollectionVersion;
use schema::FieldDescription;
use schema::FieldKind;
use schema::PolicyDescription;
use std::sync::Arc;
use storage::RegolithStore;

fn test_did() -> Did {
    Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap()
}

fn test_did2() -> Did {
    Did::new("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR").unwrap()
}

fn collection_without_policy() -> CollectionVersion {
    CollectionVersion::new(
        "users",
        "v1",
        "coll-1",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
        ],
    )
}

fn collection_with_policy() -> CollectionVersion {
    let mut col = CollectionVersion::new(
        "users",
        "v1",
        "coll-1",
        vec![
            FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
        ],
    );
    col.policy = Some(PolicyDescription::new("policy1", "users"));
    col
}

fn branchable_collection_with_policy() -> CollectionVersion {
    let mut col = collection_with_policy();
    col.is_branchable = true;
    col
}

fn branchable_collection_without_policy() -> CollectionVersion {
    let mut col = collection_without_policy();
    col.is_branchable = true;
    col
}

#[test]
fn test_no_policy_allows_all() {
    workers::block_on(async {
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = collection_without_policy();

        // Anyone should have access when there's no policy
        let allowed = check_doc_permission(
            &acp,
            &Identity::Anonymous,
            DocumentPermission::Read,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();

        assert!(allowed);
    })
    .unwrap()
}

#[test]
fn test_register_with_policy_and_identity() {
    workers::block_on(async {
        let store = Arc::new(MemoryAcpStore::new());
        let acp = LocalDocumentACP::new(store);
        let collection = collection_with_policy();
        let owner = test_did();

        // Register document
        register_doc_if_needed(&acp, Some(&owner), &collection, "doc1")
            .await
            .unwrap();

        // Verify owner has access
        let policy = collection.policy.as_ref().unwrap();
        let is_registered = acp
            .is_doc_registered(&policy.id, &policy.resource_name, "doc1")
            .await
            .unwrap();
        assert!(is_registered);
    })
    .unwrap()
}

#[test]
fn test_no_register_without_identity() {
    workers::block_on(async {
        let store = Arc::new(MemoryAcpStore::new());
        let acp = LocalDocumentACP::new(store);
        let collection = collection_with_policy();

        // Register without identity (public document)
        register_doc_if_needed(&acp, None, &collection, "doc1")
            .await
            .unwrap();

        // Document should NOT be registered
        let policy = collection.policy.as_ref().unwrap();
        let is_registered = acp
            .is_doc_registered(&policy.id, &policy.resource_name, "doc1")
            .await
            .unwrap();
        assert!(!is_registered);
    })
    .unwrap()
}

#[test]
fn branchable_permissioned_with_identity_registers_collection_object_owned_by_creator() {
    workers::block_on(async {
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = branchable_collection_with_policy();
        let owner = test_did();

        register_collection_if_needed(&acp, Some(&owner), &collection)
            .await
            .unwrap();

        let policy = collection.policy.as_ref().unwrap();
        assert!(acp
            .is_doc_registered(&policy.id, &policy.resource_name, &collection.collection_id)
            .await
            .unwrap());
        assert_eq!(
            acp.get_doc_owner(&policy.id, &policy.resource_name, &collection.collection_id)
                .await
                .unwrap(),
            Some(owner)
        );
    })
    .unwrap()
}

#[test]
fn branchable_permissioned_no_identity_registers_nothing_public() {
    workers::block_on(async {
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = branchable_collection_with_policy();

        register_collection_if_needed(&acp, None, &collection)
            .await
            .unwrap();

        let policy = collection.policy.as_ref().unwrap();
        assert!(!acp
            .is_doc_registered(&policy.id, &policy.resource_name, &collection.collection_id)
            .await
            .unwrap());
        assert!(acp
            .check_doc_access(
                &Identity::Anonymous,
                DocumentPermission::Read,
                &policy.id,
                &policy.resource_name,
                &collection.collection_id,
            )
            .await
            .unwrap());
    })
    .unwrap()
}

#[test]
fn non_branchable_registers_no_collection_object() {
    workers::block_on(async {
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = collection_with_policy();
        let owner = test_did();

        register_collection_if_needed(&acp, Some(&owner), &collection)
            .await
            .unwrap();

        let policy = collection.policy.as_ref().unwrap();
        assert!(!acp
            .is_doc_registered(&policy.id, &policy.resource_name, &collection.collection_id)
            .await
            .unwrap());
    })
    .unwrap()
}

#[test]
fn unpermissioned_branchable_is_fully_public() {
    workers::block_on(async {
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = branchable_collection_without_policy();
        let owner = test_did();

        register_collection_if_needed(&acp, Some(&owner), &collection)
            .await
            .unwrap();

        assert!(check_doc_permission(
            &acp,
            &Identity::Anonymous,
            DocumentPermission::Read,
            &collection,
            &collection.collection_id,
            None,
        )
        .await
        .unwrap());
    })
    .unwrap()
}

#[test]
fn double_collection_registration_is_idempotent() {
    workers::block_on(async {
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = branchable_collection_with_policy();
        let owner = test_did();

        register_collection_if_needed(&acp, Some(&owner), &collection)
            .await
            .unwrap();
        register_collection_if_needed(&acp, Some(&owner), &collection)
            .await
            .unwrap();

        let policy = collection.policy.as_ref().unwrap();
        assert_eq!(
            acp.get_doc_owner(&policy.id, &policy.resource_name, &collection.collection_id)
                .await
                .unwrap(),
            Some(owner)
        );
    })
    .unwrap()
}

#[test]
fn different_owner_collection_registration_fails_closed() {
    workers::block_on(async {
        // Mirrors Go's bridgeDocumentACP.RegisterDocObject: a re-registration that
        // finds the collection object already owned by a different identity must
        // error (not silently no-op), so a node cannot persist a protected
        // collection whose ACP object is owned by someone else.
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = branchable_collection_with_policy();
        let owner_a = test_did();
        let owner_b = test_did2();

        register_collection_if_needed(&acp, Some(&owner_a), &collection)
            .await
            .unwrap();

        let err = register_collection_if_needed(&acp, Some(&owner_b), &collection)
            .await
            .expect_err("different-owner re-registration must fail closed");
        assert!(
            err.to_string().contains("different owner"),
            "error should describe the owner mismatch, got: {err}"
        );

        let db::Error::DocumentAcp(source) = &err else {
            panic!("expected the typed ACP cause, got {err:?}");
        };
        assert!(matches!(source, acp::Error::DocumentAlreadyRegistered(_)));
        assert_eq!(err.to_string(), source.to_string());

        // The original owner is unchanged.
        let policy = collection.policy.as_ref().unwrap();
        assert_eq!(
            acp.get_doc_owner(&policy.id, &policy.resource_name, &collection.collection_id)
                .await
                .unwrap(),
            Some(owner_a)
        );
    })
    .unwrap()
}

#[test]
fn test_owner_has_update_permission() {
    workers::block_on(async {
        let store = Arc::new(MemoryAcpStore::new());
        let acp = LocalDocumentACP::new(store);
        let collection = collection_with_policy();
        let owner = test_did();

        // Register document
        register_doc_if_needed(&acp, Some(&owner), &collection, "doc1")
            .await
            .unwrap();

        // Owner should have update permission
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(owner.clone()),
            DocumentPermission::Update,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(allowed);
    })
    .unwrap()
}

#[test]
fn test_non_owner_denied_update_permission() {
    workers::block_on(async {
        let store = Arc::new(MemoryAcpStore::new());
        let acp = LocalDocumentACP::new(store);
        let collection = collection_with_policy();
        let owner = test_did();
        let stranger = test_did2();

        // Register document with owner
        register_doc_if_needed(&acp, Some(&owner), &collection, "doc1")
            .await
            .unwrap();

        // Stranger should NOT have update permission
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(stranger.clone()),
            DocumentPermission::Update,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(!allowed);
    })
    .unwrap()
}

#[test]
fn test_acp_context() {
    workers::block_on(async {
        let store = Arc::new(MemoryAcpStore::new());
        let acp = Arc::new(LocalDocumentACP::new(store));
        let collection = collection_with_policy();
        let owner = test_did();

        let ctx = AcpContext::new(acp, Identity::Authenticated(owner), None);

        // Register document using context
        ctx.register_doc(&collection, "doc1").await.unwrap();

        // Check permission using context
        let allowed = ctx
            .check_permission(DocumentPermission::Delete, &collection, "doc1")
            .await
            .unwrap();
        assert!(allowed);
    })
    .unwrap()
}

// ============================================================================
// Policy Transition Safety Tests
// ============================================================================

fn policy1() -> PolicyDescription {
    PolicyDescription::new("policy1", "users")
}

fn policy2() -> PolicyDescription {
    PolicyDescription::new("policy2", "users")
}

fn policy_different_resource() -> PolicyDescription {
    PolicyDescription::new("policy1", "profiles")
}

#[test]
fn test_policy_transition_none_to_none_is_safe() {
    let check = check_policy_transition(None, None);
    assert!(check.is_safe());
    assert!(!check.has_warning());
}

#[test]
fn test_policy_transition_none_to_some_is_safe() {
    // Adding a policy is safe - existing docs remain public
    let new_policy = policy1();
    let check = check_policy_transition(None, Some(&new_policy));
    assert!(check.is_safe());
    assert!(!check.has_warning());
}

#[test]
fn test_policy_transition_some_to_none_warns() {
    // Removing a policy is dangerous - protected docs become public
    let old_policy = policy1();
    let check = check_policy_transition(Some(&old_policy), None);
    assert!(!check.is_safe());
    assert!(check.has_warning());
    assert!(check.warning_message().unwrap().contains("public"));
}

#[test]
fn test_policy_transition_same_policy_is_safe() {
    let old_policy = policy1();
    let new_policy = policy1();
    let check = check_policy_transition(Some(&old_policy), Some(&new_policy));
    assert!(check.is_safe());
    assert!(!check.has_warning());
}

#[test]
fn test_policy_transition_different_resource_name_warns() {
    // Changing resource name orphans existing registrations
    let old_policy = policy1();
    let new_policy = policy_different_resource();
    let check = check_policy_transition(Some(&old_policy), Some(&new_policy));
    assert!(!check.is_safe());
    assert!(check.has_warning());
    assert!(check.warning_message().unwrap().contains("orphan"));
}

#[test]
fn test_policy_transition_different_policy_id_warns() {
    // Changing policy ID with same resource name also warns
    let old_policy = policy1();
    let new_policy = policy2();
    let check = check_policy_transition(Some(&old_policy), Some(&new_policy));
    assert!(!check.is_safe());
    assert!(check.has_warning());
    assert!(check.warning_message().unwrap().contains("policy ID"));
}

#[test]
fn test_warn_on_unsafe_logs_warning() {
    let old_policy = policy1();
    let check = warn_on_unsafe_policy_transition("users", Some(&old_policy), None);
    assert!(check.has_warning());
}

#[test]
fn test_block_unsafe_policy_transition_allows_safe() {
    let new_policy = policy1();
    let result = block_unsafe_policy_transition("users", None, Some(&new_policy), false);
    assert!(result.is_ok());
}

#[test]
fn test_block_unsafe_policy_transition_blocks_unsafe() {
    let old_policy = policy1();
    let result = block_unsafe_policy_transition("users", Some(&old_policy), None, false);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(err.to_string().contains("unsafe policy transition"));
}

#[test]
fn test_block_unsafe_policy_transition_allows_forced() {
    let old_policy = policy1();
    // Force=true allows unsafe transitions
    let result = block_unsafe_policy_transition("users", Some(&old_policy), None, true);
    assert!(result.is_ok());
}

#[test]
fn a_create_racing_a_policy_binding_conflicts_at_commit() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let owner = test_did();
        let context = defra_core::RequestContext::default()
            .with_identity(Some(owner.to_string()));
        db.add_collection(
            &context,
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("name", "Alice").unwrap();
        let mutator = DbDocMutator::new(db.clone(), db.new_txn(false).await.unwrap());
        mutator.create("Users", doc).await.unwrap();
        let writer = mutator.take_txn().await.unwrap();

        db.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store),
        ))));
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
            None,
        )
        .await
        .unwrap();

        let error = writer.commit().await.unwrap_err();
        assert!(matches!(
            error,
            db::Error::Datastore(datastore::Error::Storage(error)) if error.is_txn_conflict()
        ));
    })
    .unwrap();
}

#[test]
fn binding_a_policy_registers_retained_documents_in_the_new_version() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let owner = test_did();
        let context = defra_core::RequestContext::default()
            .with_identity(Some(owner.to_string()));
        db.add_collection(
            &context,
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        let before = db.get_collection("Users").unwrap().unwrap();
        let collection_id = before.collection_id().to_owned();
        let old_version = before.version_id().to_owned();
        let mut doc = Document::new(before.schema_arc());
        doc.set("name", "Alice").unwrap();
        let created = AutoCommitMutator::new(db.clone())
            .create("Users", doc)
            .await
            .unwrap();
        let mut deleted_doc = Document::new(before.schema_arc());
        deleted_doc.set("name", "Bob").unwrap();
        let deleted = AutoCommitMutator::new(db.clone())
            .create("Users", deleted_doc)
            .await
            .unwrap();
        AutoCommitMutator::new(db.clone())
            .delete_as(&context, "Users", &deleted.doc_id)
            .await
            .unwrap();

        let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store.clone()),
        )));
        db.set_document_acp(acp.clone());
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
            None,
        )
        .await
        .unwrap();

        let after = db.get_collection("Users").unwrap().unwrap();
        assert_eq!(after.collection_id(), collection_id);
        assert_ne!(after.version_id(), old_version);
        assert_eq!(
            after.schema().policy,
            Some(PolicyDescription::new("users-policy", "users"))
        );
        assert!(
            acp.is_doc_registered("users-policy", "users", &created.doc_id.to_string())
                .await
                .unwrap()
        );
        assert!(
            acp.is_doc_registered("users-policy", "users", &deleted.doc_id.to_string())
                .await
                .unwrap()
        );
        assert!(
            check_doc_permission(
                acp.as_ref(),
                &Identity::Authenticated(owner),
                DocumentPermission::Read,
                after.schema(),
                &created.doc_id.to_string(),
                None,
            )
            .await
            .unwrap()
        );
        assert!(
            !check_doc_permission(
                acp.as_ref(),
                &Identity::Authenticated(test_did2()),
                DocumentPermission::Read,
                after.schema(),
                &created.doc_id.to_string(),
                None,
            )
            .await
            .unwrap()
        );
        drop(db);

        let reopened = DB::open_from_arc(store.clone()).await.unwrap();
        let after_restart = reopened.get_collection("Users").unwrap().unwrap();
        assert_eq!(
            after_restart.schema().policy,
            Some(PolicyDescription::new("users-policy", "users"))
        );
        let restarted_acp = acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store),
        ));
        assert!(
            restarted_acp
                .is_doc_registered("users-policy", "users", &created.doc_id.to_string())
                .await
                .unwrap()
        );
        assert!(
            restarted_acp
                .is_doc_registered("users-policy", "users", &deleted.doc_id.to_string())
                .await
                .unwrap()
        );
    })
    .unwrap();
}

#[test]
fn binding_a_policy_refuses_an_ungoverned_collection() {
    workers::block_on(async {
        let db = Arc::new(DB::from_arc(Arc::new(RegolithStore::in_memory().unwrap())).unwrap());
        let context = defra_core::RequestContext::default()
            .with_identity(Some(test_did().to_string()));
        db.add_collection(&context, "type Users { name: String }")
            .await
            .unwrap();
        let error = db
            .patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("@governed(root:)"));
        assert!(db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .policy
            .is_none());
    })
    .unwrap();
}

#[test]
fn replacing_a_missing_policy_uses_the_go_compatibility_refusal() {
    workers::block_on(async {
        let db = Arc::new(DB::from_arc(Arc::new(RegolithStore::in_memory().unwrap())).unwrap());
        let context = defra_core::RequestContext::default()
            .with_identity(Some(test_did().to_string()));
        db.add_collection(
            &context,
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        let error = db
            .patch_collection(
                &context,
                r#"[{"op":"replace","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "invalid patch: collection policy cannot be mutated.");
        assert!(db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .policy
            .is_none());
    })
    .unwrap();
}

#[test]
fn binding_a_policy_refuses_a_provider_that_cannot_join_the_activation() {
    workers::block_on(async {
        let db = Arc::new(DB::from_arc(Arc::new(RegolithStore::in_memory().unwrap())).unwrap());
        let context = defra_core::RequestContext::default()
            .with_identity(Some(test_did().to_string()));
        db.add_collection(
            &context,
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("name", "Alice").unwrap();
        AutoCommitMutator::new(db.clone())
            .create("Users", doc)
            .await
            .unwrap();
        let acp: Arc<dyn DocumentACP> =
            Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        db.set_document_acp(acp);

        let error = db
            .patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("can join the activation transaction"));
        assert!(db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .policy
            .is_none());
    })
    .unwrap();
}

#[test]
fn binding_a_policy_refuses_an_anonymous_caller_with_documents_to_register() {
    workers::block_on(async {
        let db = Arc::new(DB::from_arc(Arc::new(RegolithStore::in_memory().unwrap())).unwrap());
        let owner = defra_core::RequestContext::default()
            .with_identity(Some(test_did().to_string()));
        db.add_collection(
            &owner,
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let mut doc = Document::new(collection.schema_arc());
        doc.set("name", "Alice").unwrap();
        AutoCommitMutator::new(db.clone())
            .create("Users", doc)
            .await
            .unwrap();
        let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(db.store().clone()),
        )));
        db.set_document_acp(acp);

        let error = db
            .patch_collection(
                &defra_core::RequestContext::default(),
                r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("requires an identity"));
        assert!(db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .policy
            .is_none());
    })
    .unwrap();
}

/// A patch that binds a policy needs a caller and a provider that joins the
/// transaction even when the collection holds no document yet: the exemption
/// an empty collection has is the activation of a stored version's.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn a_patch_binding_a_policy_on_an_empty_collection_needs_a_caller_and_a_transactional_provider() {
    workers::block_on(async {
        let patch = r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#;
        let owner = defra_core::RequestContext::default()
            .with_identity(Some(test_did().to_string()));
        for (transactional, caller, expected) in [
            (
                true,
                defra_core::RequestContext::default(),
                "requires an identity",
            ),
            (false, owner.clone(), "can join the activation transaction"),
        ] {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let db = Arc::new(DB::from_arc(store.clone()).unwrap());
            db.add_collection(
                &owner,
                r#"type Users @governed(root: "users-root") { name: String }"#,
            )
            .await
            .unwrap();
            let provider: Arc<dyn DocumentACP> = if transactional {
                Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
                    acp::PersistentZanzibarStore::from_store(store),
                )))
            } else {
                Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())))
            };
            db.set_document_acp(provider);

            let error = db.patch_collection(&caller, patch, None).await.unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            assert!(db
                .get_collection("Users")
                .unwrap()
                .unwrap()
                .schema()
                .policy
                .is_none());
        }
    })
    .unwrap();
}

#[test]
fn a_bound_policy_cannot_be_replaced_or_removed() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let context = defra_core::RequestContext::default()
            .with_identity(Some(test_did().to_string()));
        db.add_collection(
            &context,
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        let old_version = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();
        let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store),
        )));
        db.set_document_acp(acp);
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
            None,
        )
        .await
        .unwrap();

        let replace = db
            .patch_collection(
                &context,
                r#"[{"op":"replace","path":"/Users/Policy","value":{"ID":"other-policy","ResourceName":"users"}}]"#,
                None,
            )
            .await
            .unwrap_err();
        assert!(replace
            .to_string()
            .contains("collection policy cannot be mutated"));
        let remove = db
            .patch_collection(
                &context,
                r#"[{"op":"remove","path":"/Users/Policy"}]"#,
                None,
            )
            .await
            .unwrap_err();
        assert!(remove
            .to_string()
            .contains("collection policy cannot be mutated"));
        let bound_version = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();
        let activate_old = db
            .set_active_collection_version_as(&context, &old_version)
            .await
            .unwrap_err();
        assert_eq!(
            activate_old.to_string(),
            "invalid patch: collection policy cannot be mutated."
        );
        let active = db.get_collection("Users").unwrap().unwrap();
        assert_eq!(active.version_id(), bound_version);
        assert_eq!(
            active.schema().policy,
            Some(PolicyDescription::new("users-policy", "users"))
        );
    })
    .unwrap();
}

// ============================================================================
// Policy Change Mid-Transaction Tests
// ============================================================================

/// Test that documents registered before a policy change retain their
/// ACP registrations but may become orphaned if the resource name changes.
#[test]
fn test_policy_change_mid_transaction_resource_name_change() {
    workers::block_on(async {
        let store = Arc::new(MemoryAcpStore::new());
        let acp = LocalDocumentACP::new(store);
        let owner = test_did();

        // Start with policy1 (resource_name = "users")
        let collection_v1 = collection_with_policy();
        let policy_v1 = collection_v1.policy.as_ref().unwrap();

        // Register a document under the old policy
        register_doc_if_needed(&acp, Some(&owner), &collection_v1, "doc1")
            .await
            .unwrap();

        // Verify document is registered under old resource name
        assert!(acp
            .is_doc_registered(&policy_v1.id, &policy_v1.resource_name, "doc1")
            .await
            .unwrap());

        // Now create a "new version" with different resource name
        let mut collection_v2 = collection_v1.clone();
        collection_v2.policy = Some(PolicyDescription::new("policy1", "profiles"));
        let policy_v2 = collection_v2.policy.as_ref().unwrap();

        // Document should NOT be registered under new resource name
        // (simulating the orphaned registration scenario)
        assert!(!acp
            .is_doc_registered(&policy_v2.id, &policy_v2.resource_name, "doc1")
            .await
            .unwrap());

        // But the old registration still exists
        assert!(acp
            .is_doc_registered(&policy_v1.id, &policy_v1.resource_name, "doc1")
            .await
            .unwrap());
    })
    .unwrap()
}

/// Test that checking permissions uses the current collection's policy,
/// so a policy change affects permission checks immediately.
#[test]
fn test_policy_change_mid_transaction_permission_check() {
    workers::block_on(async {
        let store = Arc::new(MemoryAcpStore::new());
        let acp = LocalDocumentACP::new(store);
        let owner = test_did();
        let stranger = test_did2();

        // Register document under policy with resource_name = "users"
        let collection_v1 = collection_with_policy();
        register_doc_if_needed(&acp, Some(&owner), &collection_v1, "doc1")
            .await
            .unwrap();

        // Owner should have access
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(owner.clone()),
            DocumentPermission::Read,
            &collection_v1,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(allowed);

        // Stranger should NOT have access
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(stranger.clone()),
            DocumentPermission::Read,
            &collection_v1,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(!allowed);

        // Now check with new collection version (different resource name)
        // This simulates mid-transaction policy change
        let mut collection_v2 = collection_v1.clone();
        collection_v2.policy = Some(PolicyDescription::new("policy1", "profiles"));

        // Document is not registered under new resource name, so it appears
        // unregistered (public) and BOTH users have access
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(stranger.clone()),
            DocumentPermission::Read,
            &collection_v2,
            "doc1",
            None,
        )
        .await
        .unwrap();
        // This is the dangerous case - document becomes "public"
        assert!(allowed);
    })
    .unwrap()
}

/// Test that removing a policy mid-transaction makes documents public.
#[test]
fn test_policy_removal_mid_transaction_makes_docs_public() {
    workers::block_on(async {
        let store = Arc::new(MemoryAcpStore::new());
        let acp = LocalDocumentACP::new(store);
        let owner = test_did();
        let stranger = test_did2();

        // Register document under policy
        let collection_with_pol = collection_with_policy();
        register_doc_if_needed(&acp, Some(&owner), &collection_with_pol, "doc1")
            .await
            .unwrap();

        // Stranger denied when policy exists
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(stranger.clone()),
            DocumentPermission::Update,
            &collection_with_pol,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(!allowed);

        // Now check with collection without policy (simulating policy removal)
        let collection_no_pol = collection_without_policy();

        // Document is now "public" - everyone has access
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(stranger.clone()),
            DocumentPermission::Update,
            &collection_no_pol,
            "doc1",
            None,
        )
        .await
        .unwrap();
        // This is the dangerous case - previously protected doc is now public
        assert!(allowed);

        // Even anonymous users have access
        let allowed = check_doc_permission(
            &acp,
            &Identity::Anonymous,
            DocumentPermission::Update,
            &collection_no_pol,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(allowed);
    })
    .unwrap()
}

// =========================================================================
// Bypass tests for #738 (DAC bypass thread-local) and #739 (node identity)
// =========================================================================

#[test]
fn test_node_identity_bypass_grants_full_access() {
    workers::block_on(async {
        // A request from the node identity should be granted full access to a
        // protected document owned by a different identity.
        // Matches Go's `internal/db/collection_acp.go:60-62`.
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = collection_with_policy();
        let owner = test_did();
        let node_identity = test_did2();

        // Register the document with `owner` as the owner.
        register_doc_if_needed(&acp, Some(&owner), &collection, "doc1")
            .await
            .unwrap();

        // The node identity is a different DID — it has no document-level grants.
        // Without the bypass, this would be denied.
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(node_identity.clone()),
            DocumentPermission::Read,
            &collection,
            "doc1",
            Some(&node_identity),
        )
        .await
        .unwrap();
        assert!(allowed, "node identity must be granted full access");

        // Same for Update.
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(node_identity.clone()),
            DocumentPermission::Update,
            &collection,
            "doc1",
            Some(&node_identity),
        )
        .await
        .unwrap();
        assert!(allowed, "node identity must be granted Update access");

        // Same for Delete.
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(node_identity.clone()),
            DocumentPermission::Delete,
            &collection,
            "doc1",
            Some(&node_identity),
        )
        .await
        .unwrap();
        assert!(allowed, "node identity must be granted Delete access");
    })
    .unwrap()
}

#[test]
fn test_non_node_identity_still_denied() {
    workers::block_on(async {
        // Sanity check: with a configured node_identity, a different identity
        // must still be subject to the normal DAC checks.
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = collection_with_policy();
        let owner = test_did();
        let node_identity = test_did2();
        let stranger =
            Did::new("did:key:z6MkpZqHJYYwK7gP9eVUuLAMz3jJW4Wc8nN6F2VQ8RJ7Wn1V").unwrap();

        register_doc_if_needed(&acp, Some(&owner), &collection, "doc1")
            .await
            .unwrap();

        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(stranger),
            DocumentPermission::Read,
            &collection,
            "doc1",
            Some(&node_identity),
        )
        .await
        .unwrap();
        assert!(
            !allowed,
            "stranger must still be denied even with node_identity configured"
        );
    })
    .unwrap()
}

#[test]
fn test_node_identity_none_falls_through() {
    workers::block_on(async {
        // When node_identity is None, the bypass shortcut is skipped and DAC
        // applies normally.
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = collection_with_policy();
        let owner = test_did();
        let stranger = test_did2();

        register_doc_if_needed(&acp, Some(&owner), &collection, "doc1")
            .await
            .unwrap();

        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(stranger),
            DocumentPermission::Read,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(
            !allowed,
            "stranger must be denied when no node_identity is set"
        );
    })
    .unwrap()
}

#[test]
fn test_dac_bypass_thread_local_grants_full_access() {
    workers::block_on(async {
        // The thread-local `dac_bypass` flag (set by HTTP/FFI entry points after
        // resolving NAC `bypass-dac` permission via `should_bypass_dac`) must
        // grant access on the mutation path too.
        // This covers #738 — the previous gap was that the mutation path
        // (`check_doc_permission`) ignored this flag.
        let acp = LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()));
        let collection = collection_with_policy();
        let owner = test_did();
        let admin = test_did2();

        register_doc_if_needed(&acp, Some(&owner), &collection, "doc1")
            .await
            .unwrap();

        // Without the flag, admin is denied.
        defra_core::dac_bypass::set_dac_bypass(false);
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(admin.clone()),
            DocumentPermission::Update,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(!allowed, "admin without bypass flag must be denied");

        // With the flag set, admin is granted access regardless of DAC.
        defra_core::dac_bypass::set_dac_bypass(true);
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(admin.clone()),
            DocumentPermission::Update,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(allowed, "admin with dac_bypass flag must be granted access");

        let allowed = check_doc_permission(
            &acp,
            &Identity::Anonymous,
            DocumentPermission::Update,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(!allowed, "dac_bypass must not grant anonymous access");

        // Reset the thread-local so it doesn't leak into other tests.
        defra_core::dac_bypass::set_dac_bypass(false);
    })
    .unwrap()
}

// =========================================================================
// Parity test for #740: "writer" must NOT be a recognized relation
// =========================================================================

#[test]
fn test_writer_relation_is_not_recognized() {
    workers::block_on(async {
        // Go DefraDB uses only owner/reader/updater/deleter relations.
        // A "writer" relation (which used to be checked in local.rs) must not
        // grant Update or Read access.

        let store = Arc::new(MemoryAcpStore::new());
        let acp = LocalDocumentACP::new(store.clone());
        let collection = collection_with_policy();
        let owner = test_did();
        let granted_user = test_did2();

        register_doc_if_needed(&acp, Some(&owner), &collection, "doc1")
            .await
            .unwrap();

        // Manually insert a "writer" relation tuple via put_tuple.
        let policy = collection.policy.as_ref().unwrap();
        let ns_collection = format!("{}:{}", policy.id, policy.resource_name);
        let tuple = RelationTuple::try_new(granted_user.clone(), "writer", &ns_collection, "doc1")
            .expect("relation tuple");
        store.put_tuple(&tuple).await.unwrap();

        // The "writer" relation must NOT grant Update access (Go has no such relation).
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(granted_user.clone()),
            DocumentPermission::Update,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(
            !allowed,
            "\"writer\" relation must not grant Update — Go DefraDB uses \"updater\""
        );

        // And it must NOT grant Read either.
        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(granted_user.clone()),
            DocumentPermission::Read,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(!allowed, "\"writer\" relation must not grant Read");

        // Now grant the canonical "updater" relation and verify Read+Update work.
        let tuple = RelationTuple::try_new(
            granted_user.clone(),
            UPDATER_RELATION,
            &ns_collection,
            "doc1",
        )
        .expect("relation tuple");
        store.put_tuple(&tuple).await.unwrap();

        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(granted_user.clone()),
            DocumentPermission::Update,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(allowed, "canonical 'updater' relation must grant Update");

        let allowed = check_doc_permission(
            &acp,
            &Identity::Authenticated(granted_user),
            DocumentPermission::Read,
            &collection,
            "doc1",
            None,
        )
        .await
        .unwrap();
        assert!(
            allowed,
            "canonical 'updater' relation must imply Read (matches Go's ImplyDocumentReadPerm)"
        );
    })
    .unwrap()
}

/// A stored version of a collection with no retained documents has none to
/// register, so activating it needs neither a caller nor a provider that
/// joins the transaction: reactivating an empty bound collection works on a
/// provider that cannot.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn an_empty_bound_collection_reactivates_on_a_provider_that_cannot_join_the_transaction() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let context =
            defra_core::RequestContext::default().with_identity(Some(test_did().to_string()));
        db.add_collection(
            &context,
            r#"type Users @governed(root: "users-root") { name: String }"#,
        )
        .await
        .unwrap();
        db.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store),
        ))));
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Policy","value":{"ID":"users-policy","ResourceName":"users"}}]"#,
            None,
        )
        .await
        .unwrap();
        let bound = db.get_collection("Users").unwrap().unwrap();
        let version_id = bound.version_id().to_owned();
        db.patch_collection(
            &context,
            r#"[{"op":"replace","path":"/Users/IsActive","value":false}]"#,
            None,
        )
        .await
        .unwrap();
        assert!(db.get_collection("Users").unwrap().is_none());

        let local: Arc<dyn DocumentACP> =
            Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        db.set_document_acp(local);
        db.set_active_collection_version_as(&defra_core::RequestContext::default(), &version_id)
            .await
            .unwrap();
        assert_eq!(
            db.get_collection("Users").unwrap().unwrap().version_id(),
            version_id
        );
    })
    .unwrap();
}

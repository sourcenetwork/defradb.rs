use super::tests::SIGNING_STORE_GUARD;
use super::Node;
use crypto::Key;
use defra_core::signing::{SigningConfig, SigningKeyType};
use identity::{Identity as _, RawIdentity};

const POLICY_YAML: &str = r#"
name: Sensitive Rows
resources:
  - name: users
    relations:
      - name: reader
        types: [actor]
    permissions:
      - name: read
        expr: reader
      - name: share
        expr: reader
      - name: decrypt
        expr: reader
      - name: update
      - name: delete
"#;
const DID_A: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const DID_B: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";

async fn node_with_protected_users() -> (Node, String) {
    let node = Node::builder()
        .enable_signing()
        .with_identity_only()
        .build()
        .await
        .unwrap();
    let policy_id = node
        .with_identity(identity::Did::new(String::from(DID_A)).unwrap())
        .add_dac_policy(POLICY_YAML)
        .await
        .unwrap();
    node.with_identity(identity::Did::new(String::from(DID_A)).unwrap())
        .add_collection(&format!(
            "type Users @policy(id: \"{policy_id}\", resource: \"users\") {{ name: String }}"
        ))
        .await
        .unwrap();

    let did_a = identity::Did::new(DID_A).unwrap();
    let create = node
        .execute_request(
            query::QueryRequest::new(
                "mutation { add_Users(input: {name: \"secret\"}) { _docID } }",
            )
            .with_identity(Some(did_a)),
        )
        .await;
    assert!(!create.has_errors(), "{:?}", create.errors);
    let doc_id = create.data.as_ref().unwrap()["add_Users"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_string();
    (node, doc_id)
}

/// Generate a fresh Ed25519 node identity and register it in the process-local
/// signing registry with exportable key bytes, so `with_node_acp_enabled` can
/// match it against the database node DID.
fn register_local_node_identity() -> String {
    let private_key = crypto::generate_ed25519().unwrap();
    let identity = RawIdentity::from_ed25519(private_key.clone()).unwrap();
    let did = identity.did().unwrap().to_string();

    let public_key_bytes = identity.public_key_bytes();
    defra_core::signing::store_identity(
        &did,
        SigningConfig {
            key_type: SigningKeyType::Ed25519,
            private_key_bytes: private_key.raw().to_vec(),
            public_key_bytes: public_key_bytes.clone(),
            public_key_hex: hex::encode(&public_key_bytes),
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .expect("the store takes the identity");

    did
}

async fn visible_users(node: &Node, identity: Option<identity::Did>) -> usize {
    let response = node
        .execute_request(
            query::QueryRequest::new("query { Users { name } }").with_identity(identity),
        )
        .await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    response.data.unwrap()["Users"].as_array().unwrap().len()
}

fn metric(value: &serde_json::Value, name: &str) -> Option<u64> {
    match value {
        serde_json::Value::Object(fields) => fields
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .or_else(|| fields.values().find_map(|field| metric(field, name))),
        serde_json::Value::Array(items) => items.iter().find_map(|item| metric(item, name)),
        _ => None,
    }
}

#[test]
fn execute_explain_reports_only_documents_the_caller_may_read() {
    workers::block_on(async {
        let (node, _) = node_with_protected_users().await;
        let query = "query @explain(type: execute) { Users { name } }";

        let reader = node
            .execute_request(
                query::QueryRequest::new(query)
                    .with_identity(Some(identity::Did::new(DID_B).unwrap())),
            )
            .await;
        assert!(!reader.has_errors(), "{:?}", reader.errors);
        let reader_explain = &reader.data.unwrap()["explain"];
        assert_eq!(metric(reader_explain, "filterMatches"), Some(0));
        assert_eq!(metric(reader_explain, "docFetches"), Some(0));
        assert_eq!(metric(reader_explain, "iterations"), Some(1));

        let admin_context = defra_core::RequestContext::default()
            .with_identity(Some(DID_A.to_string()))
            .with_dac_bypass(true);
        let admin = node
            .execute_request(
                query::QueryRequest::new(query)
                    .with_identity(Some(identity::Did::new(DID_A).unwrap()))
                    .with_context(admin_context),
            )
            .await;
        assert!(!admin.has_errors(), "{:?}", admin.errors);
        assert_eq!(
            metric(&admin.data.unwrap()["explain"], "filterMatches"),
            Some(1)
        );

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[ignore = "a DAC bypass gives no standing in the relationship log: a write by an actor who does not write the document is refused when its block is judged (defra.acp.documents.pin)"]
fn an_autocommit_explained_mutation_runs_with_its_dac_bypass() {
    workers::block_on(async {
        let (node, doc_id) = node_with_protected_users().await;
        let mutation = format!(
            "mutation @explain(type: execute) {{ update_Users(docID: \"{doc_id}\", input: {{name: \"changed\"}}) {{ name }} }}"
        );
        let context = defra_core::RequestContext::default()
            .with_identity(Some(DID_B.to_string()))
            .with_dac_bypass(true);
        let response = node
            .execute_request(
                query::QueryRequest::new(mutation)
                    .with_identity(Some(identity::Did::new(DID_B).unwrap()))
                    .with_context(context),
            )
            .await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(
            response.data.unwrap()["explain"]["executionSuccess"],
            serde_json::json!(true)
        );

        let stored = node
            .execute_request(
                query::QueryRequest::new("query { Users { name } }")
                    .with_identity(Some(identity::Did::new(DID_A).unwrap())),
            )
            .await;
        assert_eq!(stored.data.unwrap()["Users"][0]["name"], "changed");
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn add_dac_policy_returns_id_and_validates_policy() {
    workers::block_on(async {
    let node = Node::builder().enable_signing().with_identity_only().build().await.unwrap();
    let policy_id = node.with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_dac_policy(POLICY_YAML).await.unwrap();
    assert!(!policy_id.is_empty());
    let bad = "name: Bad\nresources:\n  - name: users\n    relations:\n      - name: reader\n        types: [actor]\n    permissions:\n      - name: read\n        expr: undeclared\n      - name: share\n        expr: undeclared\n      - name: decrypt\n        expr: undeclared\n";
    assert!(node.with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_dac_policy(bad).await.is_err());
    node.shutdown().await.unwrap();
})
    .unwrap()
}

#[test]
fn add_collection_rejects_unregistered_policy_id() {
    workers::block_on(async {
        let node = Node::builder()
            .enable_signing()
            .with_identity_only()
            .build()
            .await
            .unwrap();
        let err = node
            .add_collection(
                "type Users @policy(id: \"deadbeef\", resource: \"users\") { name: String }",
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("policyID specified does not exist with acp. PolicyID: deadbeef"),
            "{err:#}"
        );

        node.add_collection("type Plain { name: String }")
            .await
            .expect("a schema without @policy must not need the policy store");
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
fn add_view_rejects_unregistered_policy_id() {
    workers::block_on(async {
        let node = Node::builder()
            .enable_signing()
            .with_identity_only()
            .build()
            .await
            .unwrap();
        node.add_collection("type Plain { name: String }")
            .await
            .unwrap();

        let err = node
            .add_view(
                "Plain { name }",
                "type PlainView @policy(id: \"deadbeef\", resource: \"users\") { name: String }",
                None,
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("schema policy validation error"),
            "{err:#}"
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
fn dac_share_journey_grant_and_revoke() {
    workers::block_on(async {
        let (node, doc_id) = node_with_protected_users().await;
        let did_b = identity::Did::new(DID_B).unwrap();

        assert_eq!(visible_users(&node, Some(did_b.clone())).await, 0);
        assert_eq!(visible_users(&node, None).await, 0);

        let mut updates = node.subscribe(&[events::EventName::Update]);
        let existed = node
            .with_identity(identity::Did::new(DID_A).unwrap())
            .add_dac_actor_relationship("Users", &doc_id, "reader", DID_B)
            .await
            .unwrap();
        assert!(!existed, "first grant must be newly added");
        let message = workers::timeout(std::time::Duration::from_secs(2), updates.recv())
            .await
            .expect("new grant must publish a doc-update event")
            .expect("event bus closed");
        let update = message.as_update().expect("document update");
        assert_eq!(update.doc_id, doc_id);
        assert!(!update.block.is_empty());
        assert_eq!(visible_users(&node, Some(did_b.clone())).await, 1);

        assert!(
            node.with_identity(identity::Did::new(DID_A).unwrap())
                .add_dac_actor_relationship("Users", &doc_id, "reader", DID_B)
                .await
                .unwrap(),
            "second grant reports existed_already"
        );
        assert!(
            workers::timeout(std::time::Duration::from_millis(500), updates.recv())
                .await
                .is_err(),
            "an existed-already grant must not publish a doc-update event"
        );

        assert!(node
            .with_identity(identity::Did::new(DID_A).unwrap())
            .delete_dac_actor_relationship("Users", &doc_id, "reader", DID_B)
            .await
            .unwrap());
        assert!(
            workers::timeout(std::time::Duration::from_millis(500), updates.recv())
                .await
                .is_err(),
            "a revoke must not publish a doc-update event"
        );
        assert_eq!(visible_users(&node, Some(did_b)).await, 0);
        assert!(!node
            .with_identity(identity::Did::new(DID_A).unwrap())
            .delete_dac_actor_relationship("Users", &doc_id, "reader", DID_B)
            .await
            .unwrap());
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
fn dac_relationship_rejects_owner_relation() {
    workers::block_on(async {
        let (node, doc_id) = node_with_protected_users().await;

        let add = node
            .with_identity(identity::Did::new(DID_A).unwrap()).add_dac_actor_relationship("Users", &doc_id, "owner", DID_B)
            .await
            .unwrap_err();
        assert_eq!(
            add.to_string(),
            "failed to add document actor relationship with acp: OPERATION_FORBIDDEN: cannot add owner relation"
        );
        let delete = node
            .with_identity(identity::Did::new(DID_A).unwrap()).delete_dac_actor_relationship("Users", &doc_id, "owner", DID_B)
            .await
            .unwrap_err();
        assert_eq!(
            delete.to_string(),
            "failed to delete document actor relationship with acp: OPERATION_FORBIDDEN: cannot delete owner relation"
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
fn dac_wildcard_grant_opens_document_to_every_actor() {
    workers::block_on(async {
        let (node, doc_id) = node_with_protected_users().await;

        assert!(!node
            .with_identity(identity::Did::new(DID_A).unwrap())
            .add_dac_actor_relationship("Users", &doc_id, "reader", "*")
            .await
            .unwrap());
        assert_eq!(visible_users(&node, None).await, 1);
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
fn dac_relationship_requires_a_collection_policy() {
    workers::block_on(async {
        let node = Node::builder()
            .enable_signing()
            .with_identity_only()
            .build()
            .await
            .unwrap();
        node.add_collection("type Plain { name: String }")
            .await
            .unwrap();

        let add = node
            .with_identity(identity::Did::new(DID_A).unwrap())
            .add_dac_actor_relationship("Plain", "doc-1", "reader", DID_B)
            .await
            .unwrap_err();
        assert_eq!(
            add.to_string(),
            "operation requires ACP, but collection has no policy"
        );
        let delete = node
            .with_identity(identity::Did::new(DID_A).unwrap())
            .delete_dac_actor_relationship("Plain", "doc-1", "reader", DID_B)
            .await
            .unwrap_err();
        assert_eq!(
            delete.to_string(),
            "operation requires ACP, but collection has no policy"
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
fn document_acp_handle_registers_and_checks_a_document() {
    workers::block_on(async {
        let node = Node::builder()
            .enable_signing()
            .with_identity_only()
            .build()
            .await
            .unwrap();
        let policy_id = node
            .with_identity(identity::Did::new(String::from(DID_A)).unwrap())
            .add_dac_policy(POLICY_YAML)
            .await
            .unwrap();
        let did_a = identity::Did::new(DID_A).unwrap();

        let document_acp = node.document_acp();
        document_acp
            .register_doc_object(&did_a, &policy_id, "users", "doc-x", &[])
            .await
            .unwrap();

        assert!(document_acp
            .check_doc_access(
                &acp::Identity::Authenticated(did_a),
                acp::DocumentPermission::Read,
                &policy_id,
                "users",
                "doc-x",
            )
            .await
            .unwrap());
        assert!(!document_acp
            .check_doc_access(
                &acp::Identity::Anonymous,
                acp::DocumentPermission::Read,
                &policy_id,
                "users",
                "doc-x",
            )
            .await
            .unwrap());
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
fn node_identity_does_not_bypass_protected_history_reads() {
    workers::block_on(async {
    let _serial = SIGNING_STORE_GUARD.lock().await;
    defra_core::signing::clear_identity_store();
    let node_did = register_local_node_identity();
    let node_identity = identity::Did::new(&node_did).unwrap();
    let owner = identity::Did::new(DID_A).unwrap();

    let node = Node::builder()
        .with_node_identity_did(&node_did)
        .build()
        .await
        .unwrap();
    let policy_id = node.with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_dac_policy(POLICY_YAML).await.unwrap();
    node.with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_collection(&format!(
        "type Users @policy(id: \"{policy_id}\", resource: \"users\") {{ name: String }}"
    ))
    .await
    .unwrap();

    let create = node
        .execute_request(
            query::QueryRequest::new(
                "mutation { add_Users(input: {name: \"secret\"}) { _docID } }",
            )
            .with_identity(Some(owner.clone())),
        )
        .await;
    assert!(!create.has_errors(), "{:?}", create.errors);
    let doc_id = create.data.as_ref().unwrap()["add_Users"][0]["_docID"]
        .as_str()
        .unwrap();

    assert_eq!(visible_users(&node, Some(node_identity.clone())).await, 0);

    let commits_query = format!(
        r#"query {{ _commits(docID: "{doc_id}", filter: {{fieldName: {{_eq: "_C"}}}}) {{ cid }} }}"#
    );
    let node_commits = node
        .execute_request(
            query::QueryRequest::new(&commits_query).with_identity(Some(node_identity.clone())),
        )
        .await;
    assert!(!node_commits.has_errors(), "{:?}", node_commits.errors);
    assert!(node_commits.data.unwrap()["_commits"]
        .as_array()
        .unwrap()
        .is_empty());

    let owner_commits = node
        .execute_request(query::QueryRequest::new(&commits_query).with_identity(Some(owner)))
        .await;
    assert!(!owner_commits.has_errors(), "{:?}", owner_commits.errors);
    let cid = owner_commits.data.unwrap()["_commits"][0]["cid"]
        .as_str()
        .unwrap()
        .to_string();

    node.with_identity(identity::Did::new(&node_did).unwrap()).authorized_signed_block_bytes(&cid)
        .await
        .expect_err("the process owner must satisfy document ACP when reading signed blocks");
    node.with_identity(identity::Did::new(DID_A).unwrap()).authorized_signed_block_bytes(&cid)
        .await
        .expect("the document owner may read signed block material");

    node.shutdown().await.unwrap();
    defra_core::signing::clear_identity_store();
})
    .unwrap()
}

#[test]
fn add_dac_policy_is_gated_by_node_access_control() {
    workers::block_on(async {
        let _serial = SIGNING_STORE_GUARD.lock().await;
        defra_core::signing::clear_identity_store();
        let node_did = register_local_node_identity();

        let node = Node::builder()
            .with_node_identity_did(&node_did)
            .with_node_acp_enabled()
            .build()
            .await
            .unwrap();

        let err = node
            .with_identity(identity::Did::new(String::from(DID_B)).unwrap())
            .add_dac_policy(POLICY_YAML)
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "not authorized to perform operation. Permission: add-dac-policy"
        );
        node.with_identity(identity::Did::new(String::from(&node_did)).unwrap())
            .add_dac_policy(POLICY_YAML)
            .await
            .expect("node identity must bypass NAC");

        node.shutdown().await.unwrap();
        defra_core::signing::clear_identity_store();
    })
    .unwrap()
}

/// Go's `VerifySignature` asks `verify-signature` before any block is read
/// (defra.acp.nac_core_decision): a caller without it is refused with Go's
/// message, and the node's own identity holds it without a grant.
#[test]
#[mantra_macros::req_test("defra.acp.nac_core_decision")]
fn signed_block_material_needs_verify_signature() {
    workers::block_on(async {
        let _serial = SIGNING_STORE_GUARD.lock().await;
        defra_core::signing::clear_identity_store();
        let node_did = register_local_node_identity();
        let node_identity = identity::Did::new(&node_did).unwrap();

        let node = Node::builder()
            .with_node_identity_did(&node_did)
            .with_node_acp_enabled()
            .build()
            .await
            .unwrap();
        node.with_identity(node_identity.clone())
            .add_collection("type Users { name: String }")
            .await
            .unwrap();
        let create = node
            .execute_request(
                query::QueryRequest::new("mutation { add_Users(input: {name: \"Ada\"}) { _docID } }")
                    .with_identity(Some(node_identity.clone())),
            )
            .await;
        assert!(!create.has_errors(), "{:?}", create.errors);
        let doc_id = create.data.as_ref().unwrap()["add_Users"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_string();
        let commits = node
            .execute_request(
                query::QueryRequest::new(format!(
                    r#"query {{ _commits(docID: "{doc_id}", filter: {{fieldName: {{_eq: "_C"}}}}) {{ cid }} }}"#
                ))
                .with_identity(Some(node_identity.clone())),
            )
            .await;
        assert!(!commits.has_errors(), "{:?}", commits.errors);
        let cid = commits.data.unwrap()["_commits"][0]["cid"]
            .as_str()
            .unwrap()
            .to_string();

        let err = node
            .with_identity(identity::Did::new(DID_B).unwrap())
            .authorized_signed_block_bytes(&cid)
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "not authorized to perform operation. Permission: verify-signature"
        );
        node.with_identity(node_identity)
            .authorized_signed_block_bytes(&cid)
            .await
            .expect("the node's own identity holds verify-signature");

        node.shutdown().await.unwrap();
        defra_core::signing::clear_identity_store();
    })
    .unwrap()
}

/// A policy ID is derived from its signed genesis and the nonce, the node's
/// counter, so the same owner on a node that has already registered other
/// policies cannot reproduce it through add_dac_policy. The explicit-counter
/// variant makes the ID reproducible and idempotent for the same owner.
#[test]
fn policy_id_reproducible_with_explicit_counter() {
    workers::block_on(async {
    // Both nodes sign as one owner, whose genesis with one nonce is one policy.
    let owner = || crate::SigningKey::Secp256k1(vec![0x5a; 32]);
    let creator = Node::builder().with_signing_key(owner()).with_identity_only().build().await.unwrap();
    let follower = Node::builder().with_signing_key(owner()).with_identity_only().build().await.unwrap();
    let id = creator.with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_dac_policy(POLICY_YAML).await.unwrap();

    let unrelated = "name: unrelated\nresources:\n  - name: users\n    relations:\n      - name: reader\n        types: [actor]\n    permissions:\n      - name: read\n        expr: reader\n      - name: share\n        expr: reader\n      - name: decrypt\n        expr: reader\n";
    follower.with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_dac_policy(unrelated).await.unwrap();
    let diverged = follower.with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_dac_policy(POLICY_YAML).await.unwrap();
    assert_ne!(
        diverged, id,
        "plain re-registration diverges after unrelated history"
    );

    let reproduced = follower
        .with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_dac_policy_with_counter(POLICY_YAML, 1)
        .await
        .unwrap();
    assert_eq!(reproduced, id);
    let again = follower
        .with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_dac_policy_with_counter(POLICY_YAML, 1)
        .await
        .unwrap();
    assert_eq!(again, id);

    follower
        .with_identity(identity::Did::new(String::from(DID_A)).unwrap()).add_collection(&format!(
            "type Users @policy(id: \"{reproduced}\", resource: \"users\") {{ name: String }}"
        ))
        .await
        .unwrap();
    creator.shutdown().await.unwrap();
    follower.shutdown().await.unwrap();
})
    .unwrap()
}

/// N identical policies added at once through the embedded API get N distinct
/// IDs, and IDs stay distinct after the node restarts over the same store.
#[test]
fn concurrent_identical_policy_adds_get_distinct_ids_across_a_restart() {
    workers::block_on(async {
        const ADDS: usize = 8;
        let dir = tempfile::tempdir().unwrap();
        let mut ids = Vec::new();
        {
            let node = std::sync::Arc::new(
                Node::builder()
                    .enable_signing()
                    .with_identity_only()
                    .data_path(dir.path())
                    .build()
                    .await
                    .unwrap(),
            );
            let adds: Vec<_> = (0..ADDS)
                .map(|_| {
                    let node = std::sync::Arc::clone(&node);
                    workers::spawn(None, "test", move || async move {
                        node.with_identity(identity::Did::new(String::from(DID_A)).unwrap())
                            .add_dac_policy(POLICY_YAML)
                            .await
                    })
                    .unwrap()
                })
                .collect();
            for add in adds {
                ids.push(add.await.unwrap().unwrap());
            }
            node.shutdown().await.unwrap();
        }
        let node = Node::builder()
            .enable_signing()
            .with_identity_only()
            .data_path(dir.path())
            .build()
            .await
            .unwrap();
        ids.push(
            node.with_identity(identity::Did::new(String::from(DID_A)).unwrap())
                .add_dac_policy(POLICY_YAML)
                .await
                .unwrap(),
        );
        node.shutdown().await.unwrap();

        let mut distinct = ids.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), ADDS + 1, "repeated policy IDs: {ids:?}");
    })
    .unwrap()
}

/// A node names no attested operation as a parent of a signed one: peers
/// refuse attested operations, so everything signed after one would wait on
/// them forever. An attested write still builds on everything.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.attested")]
fn a_signed_operation_is_not_built_on_an_attested_one() {
    workers::block_on(async {
        let (node, doc_id) = node_with_protected_users().await;
        node.with_identity(identity::Did::new(DID_A).unwrap())
            .add_dac_actor_relationship("Users", &doc_id, "reader", DID_B)
            .await
            .unwrap();
        let policy = node
            .database()
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .policy
            .clone()
            .unwrap()
            .id;
        let db = node.database().clone();
        let attested = db.relationship_heads(&policy, true).await.unwrap();
        assert_eq!(attested.len(), 1, "the attested grant is a head");
        assert!(
            db.relationship_heads(&policy, false)
                .await
                .unwrap()
                .is_empty(),
            "a signed write builds on no attested operation"
        );

        let anonymous = node
            .execute_request(query::QueryRequest::new(
                "mutation { add_Users(input: {name: \"the node's\"}) { _docID } }",
            ))
            .await;
        assert!(!anonymous.has_errors(), "{:?}", anonymous.errors);
        let bundle = db.policy_bundle(&policy, &[]).await.unwrap().unwrap();
        let node_did = db.node_did().unwrap().to_string();
        let signed: Vec<_> = bundle
            .operations
            .iter()
            .filter_map(|op| {
                let block = db::access::relationships::OperationBlock::decode(&op.block).ok()?;
                let document =
                    db::access::relationships::OperationDocument::decode(&op.document).ok()?;
                (document.body.author == node_did).then_some(block.body.parents)
            })
            .collect();
        assert_eq!(
            signed,
            [Vec::<cid::Cid>::new()],
            "the node's create names no parent"
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

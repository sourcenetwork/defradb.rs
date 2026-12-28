use super::Node;
use defra_core::RequestContext;
use identity::Did;

const A: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const B: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
const POLICY: &str = "name: Rows\nresources:\n  - name: rows\n    relations:\n      - name: reader\n        types: [actor]\n    permissions:\n      - name: read\n        expr: reader\n      - name: share\n        expr: reader\n      - name: decrypt\n        expr: reader\n      - name: finalize\n      - name: update\n      - name: delete\n";

async fn fixture() -> (Node, String, String) {
    let node = Node::builder()
        .enable_signing()
        .with_identity_only()
        .build()
        .await
        .unwrap();
    let owner_context = defra_core::RequestContext::ambient().with_identity(Some(String::from(A)));
    let policy = node
        .core()
        .create_dac_policy(&owner_context, POLICY)
        .await
        .unwrap();
    node.with_identity(identity::Did::new(String::from(A)).unwrap()).add_collection(&format!("type Users @policy(id: \"{policy}\", resource: \"rows\") {{ name: String }}\ntype Other {{ name: String }}"))
        .await.unwrap();
    let response = node
        .execute_request(
            query::QueryRequest::new(
                "mutation { add_Users(input: {name: \"private\"}) { _docID } }",
            )
            .with_identity(Some(Did::new(A).unwrap())),
        )
        .await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    let doc = response.data.unwrap()["add_Users"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned();
    (node, policy, doc)
}

fn actor(did: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(did.to_owned()))
}

#[test]
fn owner_observation_preserves_actor_document_and_collection_boundaries() {
    workers::block_on(async {
        let (node, _, doc) = fixture().await;
        let context = RequestContext::default();
        let handle = node.runner().begin_txn_as(&context, true).await.unwrap();
        let result = node
            .with_transaction(handle.parse::<defra_core::TxnId>().unwrap())
            .observe_document_owners(
                "Users",
                std::slice::from_ref(&doc),
                Some(Did::new(A).unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(result[0].doc_id, doc);
        assert!(result[0].visible);
        assert_eq!(result[0].owner.as_ref().map(Did::as_str), Some(A));
        let denied = node
            .with_transaction(handle.parse::<defra_core::TxnId>().unwrap())
            .observe_document_owners(
                "Users",
                std::slice::from_ref(&doc),
                Some(Did::new(B).unwrap()),
            )
            .await
            .unwrap();
        assert!(denied[0].owner.is_none());
        assert!(!denied[0].visible);
        assert!(node
            .runner()
            .observe_document_owners_in_txn(
                actor(B),
                &handle,
                "Users",
                std::slice::from_ref(&doc),
                Some(Did::new(A).unwrap())
            )
            .await
            .is_err());
        let wrong = node
            .with_transaction(handle.parse::<defra_core::TxnId>().unwrap())
            .observe_document_owners(
                "Other",
                std::slice::from_ref(&doc),
                Some(Did::new(A).unwrap()),
            )
            .await;
        let observations = wrong.unwrap();
        assert_eq!(observations.len(), 1);
        assert!(observations[0].owner.is_none());
        assert!(!observations[0].visible);
        node.runner()
            .discard_txn_as(&context, &handle)
            .await
            .unwrap();
        let hidden = node
            .runner()
            .begin_txn_as(&RequestContext::default(), true)
            .await
            .unwrap();
        let result = node
            .with_transaction(hidden.parse::<defra_core::TxnId>().unwrap())
            .observe_document_owners("Users", &[doc], Some(Did::new(B).unwrap()))
            .await
            .unwrap();
        assert!(result[0].owner.is_none());
        assert!(!result[0].visible);
        node.runner()
            .discard_txn_as(&RequestContext::default(), &hidden)
            .await
            .unwrap();
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn owner_observation_reports_the_registrant_to_a_different_authorized_reader() {
    workers::block_on(async {
        let (node, policy, doc) = fixture().await;
        let _ = &policy;
        node.with_identity(Did::new(A).unwrap())
            .add_dac_actor_relationship("Users", &doc, "reader", B)
            .await
            .unwrap();
        let context = RequestContext::default();
        let handle = node.runner().begin_txn_as(&context, true).await.unwrap();
        let observations = node
            .with_transaction(handle.parse::<defra_core::TxnId>().unwrap())
            .observe_document_owners(
                "Users",
                std::slice::from_ref(&doc),
                Some(Did::new(B).unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(observations.len(), 1);
        assert!(observations[0].visible);
        assert_eq!(observations[0].owner.as_ref().map(Did::as_str), Some(A));
        node.runner()
            .discard_txn_as(&context, &handle)
            .await
            .unwrap();
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
fn owner_visibility_distinguishes_public_rows_from_denied_and_missing_rows() {
    workers::block_on(async {
        let (node, _, private) = fixture().await;
        let created = node
            .execute_request(
                query::QueryRequest::new(
                    "mutation { add_Other(input: {name: \"public\"}) { _docID } }",
                )
                .with_identity(Some(Did::new(A).unwrap())),
            )
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let public = created.data.unwrap()["add_Other"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        let context = RequestContext::default();
        let handle = node.runner().begin_txn_as(&context, true).await.unwrap();
        let rows = node
            .with_transaction(handle.parse::<defra_core::TxnId>().unwrap())
            .observe_document_owners(
                "Other",
                &[public.clone(), private.clone()],
                Some(Did::new(B).unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].doc_id, public);
        assert!(rows[0].visible);
        assert!(rows[0].owner.is_none());
        assert_eq!(rows[1].doc_id, private);
        assert!(!rows[1].visible);
        assert!(rows[1].owner.is_none());
        let hidden = node
            .with_transaction(handle.parse::<defra_core::TxnId>().unwrap())
            .observe_document_owners("Users", &[private], Some(Did::new(B).unwrap()))
            .await
            .unwrap();
        assert!(!hidden[0].visible);
        assert!(hidden[0].owner.is_none());
        node.runner()
            .discard_txn_as(&context, &handle)
            .await
            .unwrap();
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

/// Whether `lake` runs here. The Lean Conformance job sets
/// `DEFRA_REQUIRE_LAKE=1`, where a missing toolchain fails the test instead of
/// skipping it.
fn lake_runs() -> bool {
    let runs = std::process::Command::new("lake")
        .current_dir(lean_project())
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        runs || std::env::var("DEFRA_REQUIRE_LAKE").as_deref() != Ok("1"),
        "DEFRA_REQUIRE_LAKE=1 and lake is not runnable"
    );
    runs
}

/// The Lean project: `lake` picks its toolchain from the directory it runs in.
fn lean_project() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../proofs/lean")
}

fn fact_arg(value: bool) -> &'static str {
    if value {
        "1"
    } else {
        "0"
    }
}

fn modeled_access(mode: &str, facts: [bool; 14]) -> super::DocumentAccessDecision {
    run_access_oracle(
        "AccessOracle.lean",
        [mode].into_iter().chain(facts.map(fact_arg)),
    )
}

fn modeled_authoritative_absence(
    authority: bool,
    disclosure: bool,
    presence: bool,
    access: Option<bool>,
) -> super::DocumentAccessDecision {
    run_access_oracle(
        "AuthoritativeAbsenceOracle.lean",
        [
            fact_arg(authority),
            fact_arg(disclosure),
            fact_arg(presence),
            access.map_or("none", fact_arg),
        ],
    )
}

fn run_access_oracle<'argument, A>(oracle: &str, args: A) -> super::DocumentAccessDecision
where
    A: IntoIterator<Item = &'argument str>,
{
    let output = std::process::Command::new("lake")
        .current_dir(lean_project())
        .args(["env", "lean", "--run", oracle])
        .args(args)
        .output()
        .expect("run Lean access owner");
    assert!(
        output.status.success(),
        "{oracle}: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    match String::from_utf8(output.stdout).unwrap().trim() {
        "allowed" | "visible" => super::DocumentAccessDecision::Visible,
        "denied" => super::DocumentAccessDecision::Denied,
        "notFound" => super::DocumentAccessDecision::NotFound,
        "unknown" => super::DocumentAccessDecision::Unknown,
        other => panic!("unexpected Lean access result: {other}"),
    }
}

#[test]
#[ignore = "a document a policy's relationship log creates stays under access control: unregistering it no longer makes it public, so the unregistered case this test reaches by unregistering cannot be reached (stage 4 of the document ACP replacement)"]
fn unified_access_matches_lean_and_validates_authority_at_commit() {
    use super::{DocumentAccessMode, NodePermission};
    use crypto::Key;
    use identity::Identity as _;
    if !lake_runs() {
        return;
    }
    let hidden = modeled_access(
        "read",
        [
            true, true, true, true, true, true, false, true, true, true, true, false, false, false,
        ],
    );
    let visible = modeled_access(
        "read",
        [
            true, true, true, true, true, true, true, true, true, true, true, false, false, false,
        ],
    );
    let denied_node = modeled_access(
        "named",
        [
            true, true, true, true, false, false, false, true, true, true, true, false, true, false,
        ],
    );
    let denied_dac = modeled_access(
        "named",
        [
            true, true, true, true, false, false, false, true, true, true, true, true, false, false,
        ],
    );
    let allowed = modeled_access(
        "named",
        [
            true, true, true, true, false, false, false, true, true, true, true, true, true, false,
        ],
    );
    let missing = modeled_access(
        "named",
        [
            true, true, true, true, false, false, false, false, true, true, true, true, true, false,
        ],
    );
    let unregistered = modeled_access(
        "named",
        [
            true, true, true, true, false, false, false, true, false, true, true, true, false, true,
        ],
    );
    let inactive = modeled_access(
        "named",
        [
            true, true, true, true, false, false, false, true, true, true, false, true, true, false,
        ],
    );
    let denied_document = modeled_authoritative_absence(false, true, true, Some(false));
    let ordinary_missing = modeled_authoritative_absence(false, true, false, None);
    let public_document = modeled_authoritative_absence(true, true, true, Some(true));
    let _authoritative_missing = modeled_authoritative_absence(true, true, false, None);
    let masked_denial = modeled_authoritative_absence(true, false, true, Some(false));
    let masked_missing = modeled_authoritative_absence(true, false, false, None);
    assert_eq!(denied_document, super::DocumentAccessDecision::Denied);
    assert_eq!(public_document, super::DocumentAccessDecision::Visible);
    assert_eq!(unregistered, super::DocumentAccessDecision::Denied);
    workers::block_on(async {
        let _serial = super::tests::SIGNING_STORE_GUARD.lock().await;
        let key = crypto::generate_ed25519().unwrap();
        let identity = identity::RawIdentity::from_ed25519(key.clone()).unwrap();
        let owner = identity.did().unwrap().to_string();
        let public = identity.public_key_bytes();
        defra_core::signing::store_identity(&owner, defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::Ed25519,
            private_key_bytes: key.raw().to_vec(), public_key_hex: hex::encode(&public),
            public_key_bytes: public, remote_signer: None, signing_authorization: None,
        }).expect("the store takes the identity");
        let node = Node::builder().with_node_identity_did(&owner).with_node_acp_enabled().build().await.unwrap();
        let owner_context = actor(&owner);
        let policy = node.core().create_dac_policy(&owner_context, POLICY).await.unwrap();
        node.with_identity(identity::Did::new(&owner).unwrap()).add_collection(&format!("type Users @policy(id: \"{policy}\", resource: \"rows\") {{ name: String }}\ntype Other {{ name: String }}")).await.unwrap();
        let response = node.execute("mutation { add_Users(input: {name: \"private\"}) { _docID } }").await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        let doc = response.data.unwrap()["add_Users"][0]["_docID"].as_str().unwrap().to_owned();
        let subject = Did::new(B).unwrap();
        let ids = vec![doc.clone(), "missing".into()];
        let named = || DocumentAccessMode::Named { permission: "read".into(), node_permission: NodePermission::DocumentRead };
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        defra_core::dac_bypass::set_dac_bypass(true);
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), DocumentAccessMode::DelegatedRead).await.unwrap(), [hidden, hidden]);
        defra_core::dac_bypass::set_dac_bypass(false);
        assert!(node.runner().observe_document_access_in_txn(actor(B), &query::TransactionHandle::new(txn.to_string()), "Users", &ids, subject.clone(), DocumentAccessMode::DelegatedRead).await.is_err());
        node.with_transaction(txn).discard().await.unwrap();
        let denied_context = actor(B);
        let denied_handle = node.runner().begin_txn_as(&denied_context, true).await.unwrap();
        let denied = node.runner().observe_document_access_in_txn(denied_context.clone(), &denied_handle, "Users", &ids, subject.clone(), DocumentAccessMode::DelegatedRead).await;
        assert!(denied.is_err(), "the transaction principal must pass the node read gate");
        node.runner().discard_txn_as(&denied_context, &denied_handle).await.unwrap();
        node.with_identity(identity::Did::new(&owner).unwrap()).add_dac_actor_relationship("Users", &doc, "reader", B).await.unwrap();
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), DocumentAccessMode::DelegatedRead).await.unwrap(), [visible, hidden]);
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), named()).await.unwrap(), [denied_node, missing]);
        node.with_transaction(txn).discard().await.unwrap();
        let nac = node.nac_manager().clone();
        let owner_did = Did::new(&owner).unwrap();
        let actor_did = subject.clone();
        node.on_acp(move || async move {
            nac.add_permission_grant(&owner_did, &actor_did, NodePermission::DocumentRead).await.map_err(crate::Error::NacInit)?;
            nac.add_permission_grant(&owner_did, &actor_did, NodePermission::DocumentUpdate).await.map_err(crate::Error::NacInit)?;
            nac.add_permission_grant(&owner_did, &actor_did, NodePermission::CollectionGet).await.map_err(crate::Error::NacInit)?;
            Ok(())
        }).await.unwrap();
        let principal_context = actor(B);
        let principal_txn = node.runner().begin_txn_as(&principal_context, false).await.unwrap();
        assert_eq!(node.runner().observe_document_access_in_txn(principal_context.clone(), &principal_txn, "Users", &ids, subject.clone(), DocumentAccessMode::DelegatedRead).await.unwrap(), [visible, hidden]);
        let principal_write = query::QueryRequest::new("mutation { add_Other(input: {name: \"guarded\"}) { _docID } }")
            .with_identity(Some(subject.clone())).with_context(principal_context.clone());
        let response = node.runner().execute_in_txn(principal_write, &principal_txn).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        let nac = node.nac_manager().clone();
        let owner_did = Did::new(&owner).unwrap();
        let actor_did = subject.clone();
        // A delegated read is a query: its node gate is Go's `get-collection`.
        node.on_acp(move || async move { nac.remove_permission_grant(&owner_did, &actor_did, NodePermission::CollectionGet).await.map_err(crate::Error::NacInit)?; Ok(()) }).await.unwrap();
        assert!(node.runner().commit_txn_as(&principal_context, &principal_txn).await.is_err(), "principal NAC revocation must conflict with delegated read's guarded commit");
        let nac = node.nac_manager().clone();
        let owner_did = Did::new(&owner).unwrap();
        let actor_did = subject.clone();
        node.on_acp(move || async move { nac.add_permission_grant(&owner_did, &actor_did, NodePermission::CollectionGet).await.map_err(crate::Error::NacInit)?; Ok(()) }).await.unwrap();
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), named()).await.unwrap(), [allowed, missing]);
        let response = node.with_transaction(txn).execute_request(query::QueryRequest::new("mutation { add_Other(input: {name: \"guarded\"}) { _docID } }")).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        let nac = node.nac_manager().clone();
        let owner_did = Did::new(&owner).unwrap();
        let actor_did = subject.clone();
        node.on_acp(move || async move { nac.remove_permission_grant(&owner_did, &actor_did, NodePermission::DocumentRead).await.map_err(crate::Error::NacInit)?; Ok(()) }).await.unwrap();
        assert!(node.with_transaction(txn).commit().await.is_err(), "actor NAC revocation must conflict with guarded commit");
        let nac = node.nac_manager().clone();
        let owner_did = Did::new(&owner).unwrap();
        let actor_did = subject.clone();
        node.on_acp(move || async move { nac.add_permission_grant(&owner_did, &actor_did, NodePermission::DocumentRead).await.map_err(crate::Error::NacInit)?; Ok(()) }).await.unwrap();
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), named()).await.unwrap(), [allowed, missing]);
        let response = node.with_transaction(txn).execute_request(query::QueryRequest::new("mutation { add_Other(input: {name: \"guarded\"}) { _docID } }")).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        node.with_identity(identity::Did::new(&owner).unwrap()).delete_dac_actor_relationship("Users", &doc, "reader", B).await.unwrap();
        assert!(node.with_transaction(txn).commit().await.is_err(), "named DAC revocation must conflict with guarded commit");
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), named()).await.unwrap(), [denied_dac, missing]);
        node.with_transaction(txn).discard().await.unwrap();
        node.with_identity(identity::Did::new(&owner).unwrap()).add_dac_actor_relationship("Users", &doc, "reader", B).await.unwrap();
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), named()).await.unwrap(), [allowed, missing]);
        let response = node.with_transaction(txn).execute_request(query::QueryRequest::new("mutation { add_Other(input: {name: \"guarded\"}) { _docID } }")).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        let nac = node.nac_manager().clone();
        let caller = db::NacCaller { identity: Some(Did::new(&owner).unwrap()), node: Some(Did::new(&owner).unwrap()) };
        node.on_acp(move || async move { nac.disable_as(&caller).await.map_err(crate::Error::NacInit)?; Ok(()) }).await.unwrap();
        assert!(node.with_transaction(txn).commit().await.is_err(), "disabling NAC must conflict with guarded commit");
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), named()).await.unwrap(), [inactive, missing]);
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), DocumentAccessMode::DelegatedRead).await.unwrap(), [visible, hidden]);
        node.with_transaction(txn).discard().await.unwrap();
        let nac = node.nac_manager().clone();
        let caller = db::NacCaller { identity: Some(Did::new(&owner).unwrap()), node: Some(Did::new(&owner).unwrap()) };
        node.on_acp(move || async move { nac.re_enable_as(&caller).await.map_err(crate::Error::NacInit)?; Ok(()) }).await.unwrap();
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        let scoped_update = DocumentAccessMode::AuthoritativeDocument {
            permission: acp::DocumentPermission::Update,
            node_permission: NodePermission::DocumentRead,
        };
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), scoped_update).await.unwrap(), [masked_denial, masked_missing]);
        node.with_transaction(txn).discard().await.unwrap();
        let nac = node.nac_manager().clone();
        let owner_did = Did::new(&owner).unwrap();
        let actor_did = subject.clone();
        node.on_acp(move || async move {
            nac.add_permission_grant(&owner_did, &actor_did, NodePermission::DacBypass).await.map_err(crate::Error::NacInit)?;
            Ok(())
        }).await.unwrap();
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        let document = DocumentAccessMode::Document {
            permission: acp::DocumentPermission::Update,
            node_permission: NodePermission::DocumentRead,
        };
        assert_eq!(node.with_transaction(txn).observe_document_access("Users", &ids, subject.clone(), document).await.unwrap(), [denied_document, ordinary_missing]);
        node.with_transaction(txn).discard().await.unwrap();
        node.shutdown().await.unwrap();
        defra_core::signing::clear_identity_store();
    }).unwrap();
}

#[test]
fn unified_named_access_follows_parent_and_conflicts_on_parent_revoke() {
    use super::{DocumentAccessMode, NodePermission};
    if !lake_runs() {
        return;
    }
    let allowed = modeled_access(
        "named",
        [
            true, true, true, true, false, false, false, true, true, true, true, true, true, false,
        ],
    );
    workers::block_on(async {
        let node = Node::builder().enable_signing().with_identity_only().build().await.unwrap();
        let owner_context = actor(A);
        let policy = node.core().create_dac_policy(&owner_context, r#"
name: filesystem
resources:
- name: directory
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
  - name: finalize
  - name: update
  - name: delete
- name: file
  relations:
  - name: parent
    types: [directory]
  permissions:
  - name: read
    expr: parent->read
  - name: share
    expr: parent->read
  - name: decrypt
    expr: parent->read
  - name: finalize
  - name: update
  - name: delete
"#).await.unwrap();
        node.with_identity(identity::Did::new(A).unwrap()).add_collection(&format!("type Directory @policy(id: \"{policy}\", resource: \"directory\") {{ name: String }}\ntype File @policy(id: \"{policy}\", resource: \"file\") {{ name: String parent: Directory @immutable @policy(relation: \"parent\") }}\ntype Other {{ name: String }}")).await.unwrap();
        // The file's parent edge is the link its create carries: a grant of
        // `parent` through the relationship API passes no permission on
        // (acp1.5 ruling E2).
        let mut ids = Vec::new();
        for (collection, input) in [("Directory", String::new()), ("File", String::from(", parent: \"{directory}\""))] {
            let input = input.replace("{directory}", ids.first().map_or("", String::as_str));
            let response = node.execute_request(query::QueryRequest::new(format!("mutation {{ add_{collection}(input: {{name: \"x\"{input}}}) {{ _docID }} }}")).with_identity(Some(Did::new(A).unwrap()))).await;
            assert!(!response.has_errors(), "{:?}", response.errors);
            ids.push(response.data.unwrap()[format!("add_{collection}")][0]["_docID"].as_str().unwrap().to_owned());
        }
        node.with_identity(identity::Did::new(A).unwrap()).add_dac_actor_relationship("Directory", &ids[0], "reader", B).await.unwrap();
        let nac = node.nac_manager().clone();
        node.on_acp(move || async move {
            let owner = Did::new(A).unwrap();
            let subject = Did::new(B).unwrap();
            nac.enable(&owner).await.map_err(crate::Error::NacInit)?;
            nac.add_permission_grant(&owner, &subject, NodePermission::DocumentRead).await.map_err(crate::Error::NacInit)?;
            Ok(())
        }).await.unwrap();
        let txn = node.new_txn(false).await.map(|txn| txn.detach()).unwrap();
        let mode = DocumentAccessMode::Named { permission: "read".into(), node_permission: NodePermission::DocumentRead };
        assert_eq!(node.with_transaction(txn).observe_document_access("File", &[ids[1].clone()], Did::new(B).unwrap(), mode).await.unwrap(), [allowed]);
        let response = node.with_transaction(txn).execute_request(query::QueryRequest::new("mutation { add_Other(input: {name: \"guarded\"}) { _docID } }").with_identity(Some(Did::new(A).unwrap()))).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert!(node.with_identity(identity::Did::new(A).unwrap()).delete_dac_actor_relationship("Directory", &ids[0], "reader", B).await.unwrap());
        assert!(node.with_transaction(txn).commit().await.is_err(), "revoking an inherited grant must conflict with the guarded commit");
        node.shutdown().await.unwrap();
    }).unwrap();
}

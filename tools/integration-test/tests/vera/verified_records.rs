use std::sync::Arc;

use acp::{DocumentACP as _, DocumentPermission, Identity};
use commonware_codec::Encode as _;
use integration_test::USER_ACP_POLICY;
use vera::{AcpTuning, SubjectRef, VeraDocumentACP, VeraProvider, VeraRsProvider};

use super::helpers;

/// The actor the permission scenario grants and revokes.
const READER: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
/// The team whose editors write the specification policy's files.
const EDITORS: &str = "editors";

#[nuclei::test]
#[serial_test::serial]
async fn archived_owner_record_does_not_authorize_access() {
    edge::compat(async {
        let hub = helpers::start_hub_cluster().await;
        let keys = vera_harness::cluster::KeySet::builder()
            .nodes(1)
            .seed(0)
            .build()
            .expect("bootstrap keys");
        let consensus_key = hex::encode(keys.epoch_info().output.public().public().encode());
        let worker_dir = tempfile::tempdir().unwrap();
        let keyring =
            keyring::FileKeyring::open(worker_dir.path().join("keys"), b"test-password").unwrap();
        let worker =
            vera::vera_rs::NativeWorker::open(&worker_dir.path().join("worker"), &keyring, 9001)
                .unwrap();
        let owner = helpers::funded_identity();
        let private_key = hex::decode(&owner.private_key_hex).expect("owner key");
        let provider = Arc::new(
            VeraRsProvider::new(
                hub.node(0).rpc_url(),
                &consensus_key,
                vera::vera_rs::GenesisSource::Unnamed,
                &private_key,
                worker,
                &AcpTuning::default(),
                None,
                &edge::testing::edge(),
            )
            .await
            .expect("provider"),
        );
        archived_owner_record(provider).await;
    })
    .await;
}

/// An archived owner record authorizes nothing, and a document that was
/// never registered is not public. Run against whatever node `provider`
/// reaches.
pub(super) async fn archived_owner_record(provider: Arc<VeraRsProvider>) {
    let owner_did = provider.self_did().unwrap();
    let policy = provider
        .create_policy(USER_ACP_POLICY, None)
        .await
        .expect("policy");
    let token = provider
        .create_bearer_token(&owner_did)
        .await
        .expect("delegation");
    provider
        .register_object(&token, &policy, "users", "archived-document", &[])
        .await
        .expect("register object");
    assert!(provider
        .verify_access(&policy, "users", "archived-document", "owner", &owner_did)
        .await
        .expect("owner proof"));
    let document_acp = VeraDocumentACP::new(provider.clone());
    assert_eq!(
        document_acp
            .get_doc_owner(&policy, "users", "archived-document")
            .await
            .unwrap()
            .unwrap()
            .as_str(),
        owner_did
    );
    assert!(document_acp
        .is_doc_registered(&policy, "users", "archived-document")
        .await
        .unwrap());
    assert_eq!(
        provider
            .query_object_owner(&format!("0x{policy}"), "users", "archived-document")
            .await
            .unwrap(),
        (true, owner_did.clone())
    );
    assert!(!document_acp
        .is_doc_registered(&policy, "users", "never-registered")
        .await
        .unwrap());
    // A separator in a resource name names another resource, not a path
    // into this one: its object has no owner.
    assert_eq!(
        provider
            .query_object_owner(&policy, "users/other", "archived-document")
            .await
            .unwrap(),
        (false, String::new())
    );
    // A document delete no longer archives the shared object (a replica may
    // still refuse the delete), so nothing changes for it.
    document_acp
        .unregister_doc_object(&policy, "users", "archived-document")
        .await
        .expect("a document delete leaves the shared object alone");
    assert!(document_acp
        .is_doc_registered(&policy, "users", "archived-document")
        .await
        .unwrap());
    // An operator archives it through the provider.
    provider
        .archive_object(&token, &policy, "users", "archived-document")
        .await
        .expect("archive");
    assert!(!document_acp
        .is_doc_registered(&policy, "users", "archived-document")
        .await
        .unwrap());
    assert!(document_acp
        .get_doc_owner(&policy, "users", "archived-document")
        .await
        .unwrap()
        .is_none());
    for _ in 0..2 {
        assert!(
            !provider
                .verify_access(&policy, "users", "archived-document", "owner", &owner_did)
                .await
                .expect("archived owner proof"),
            "retained ownership must not grant access after archival"
        );
    }
    for identity in [
        Identity::anonymous(),
        Identity::authenticated(identity::Did::new(&owner_did).unwrap()),
    ] {
        for object_id in ["archived-document", "never-registered"] {
            assert!(
                !document_acp
                    .check_doc_access(
                        &identity,
                        DocumentPermission::Read,
                        &policy,
                        "users",
                        object_id
                    )
                    .await
                    .expect("document access"),
                "missing registration must not make a Vera policy document public"
            );
        }
    }
}

#[nuclei::test]
#[serial_test::serial]
async fn native_permissions_honor_policy_exclusions_and_cross_object_rules() {
    edge::compat(async {
        let mut hub = helpers::start_hub_cluster().await;
        let keys = vera_harness::cluster::KeySet::builder()
            .nodes(1)
            .seed(0)
            .build()
            .unwrap();
        let consensus_key = hex::encode(keys.epoch_info().output.public().public().encode());
        let worker_dir = tempfile::tempdir().unwrap();
        let keyring =
            keyring::FileKeyring::open(worker_dir.path().join("keys"), b"test-password").unwrap();
        let worker =
            vera::vera_rs::NativeWorker::open(&worker_dir.path().join("worker"), &keyring, 9001)
                .unwrap();
        let owner = helpers::funded_identity();
        let provider = Arc::new(
            VeraRsProvider::new(
                hub.node(0).rpc_url(),
                &consensus_key,
                vera::vera_rs::GenesisSource::Unnamed,
                &hex::decode(&owner.private_key_hex).unwrap(),
                worker,
                &AcpTuning {
                    trust_period: std::time::Duration::from_secs(15),
                    ..AcpTuning::default()
                },
                None,
                &edge::testing::edge(),
            )
            .await
            .unwrap(),
        );
        let Permissions {
            document_acp,
            identity,
            policy,
            spec_policy,
            bearer,
            subject,
            owner_did,
        } = permissions(provider.clone()).await;
        hub.kill_node(0);
        // Outlive the shortened trust period configured above.
        nuclei::time::sleep(std::time::Duration::from_secs(31)).await;
        let error = document_acp
            .check_doc_access(
                &identity,
                DocumentPermission::Read,
                &policy,
                "file",
                "report",
            )
            .await
            .unwrap_err();
        // The read waits for a fresh revision the killed node never sends,
        // until the decision's own deadline ends it.
        assert!(
            error.to_string().contains("stale") || error.to_string().contains("no answer within"),
            "{error:?}"
        );
        let error = provider
            .query_object_owner(&policy, "file", "report")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("stale"), "{error:?}");

        hub.restart_node(0).unwrap();
        hub.wait_ready(std::time::Duration::from_secs(30))
            .await
            .unwrap();
        nuclei::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match document_acp
                    .check_doc_access(
                        &identity,
                        DocumentPermission::Read,
                        &policy,
                        "file",
                        "report",
                    )
                    .await
                {
                    Ok(allowed) => {
                        assert!(allowed);
                        break;
                    }
                    Err(error) => {
                        assert!(error.to_string().contains("stale"), "{error:?}");
                        let error = provider
                            .query_object_owner(&policy, "file", "report")
                            .await
                            .unwrap_err();
                        assert!(error.to_string().contains("stale"), "{error:?}");
                        nuclei::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                }
            }
        })
        .await
        .expect("fresh verified revision after Hub restart");
        assert!(document_acp
            .check_doc_access(
                &identity,
                DocumentPermission::Read,
                &spec_policy,
                "file",
                "report"
            )
            .await
            .unwrap());
        provider
            .delete_relationship(&bearer, &spec_policy, "team", EDITORS, "editor", &subject)
            .await
            .unwrap();
        assert!(!document_acp
            .check_doc_access(
                &identity,
                DocumentPermission::Read,
                &spec_policy,
                "file",
                "report"
            )
            .await
            .unwrap());

        assert_eq!(
            provider
                .query_object_owner(&policy, "file", "report")
                .await
                .unwrap(),
            (true, owner_did)
        );
    })
    .await;
}

/// What the permission scenario leaves behind for a caller that goes on.
pub(super) struct Permissions {
    pub document_acp: VeraDocumentACP,
    pub identity: Identity,
    pub policy: String,
    pub spec_policy: String,
    pub bearer: String,
    pub subject: SubjectRef,
    pub owner_did: String,
}

/// Exclusions, cross-object rules and a stored policy specification are
/// honored by proven reads. Run against whatever node `provider` reaches.
pub(super) async fn permissions(provider: Arc<VeraRsProvider>) -> Permissions {
    let owner_did = provider.self_did().unwrap();
    let policy = provider
        .create_policy(
            r#"name: permissions
resources:
  - name: file
    relations:
      - name: reader
      - name: blocked
      - name: approved
        types: [group->member]
      - name: suspended_by
        types: [file]
    permissions:
      - name: read
        expr: (reader & approved) - suspended_by->blocked
  - name: group
    relations:
      - name: member
        types: [actor]
"#,
            None,
        )
        .await
        .unwrap();
    let bearer = provider.create_bearer_token(&owner_did).await.unwrap();
    provider
        .register_object(&bearer, &policy, "file", "report", &[])
        .await
        .unwrap();
    let reader = READER;
    let subject = SubjectRef::Actor(reader.into());
    provider
        .set_relationship(&bearer, &policy, "file", "report", "reader", &subject)
        .await
        .unwrap();
    assert!(
        !provider
            .verify_access(&policy, "file", "report", "read", reader)
            .await
            .unwrap(),
        "a reader relation alone does not satisfy the policy"
    );
    provider
        .register_object(&bearer, &policy, "group", "editors", &[])
        .await
        .unwrap();
    provider
        .set_relationship(&bearer, &policy, "group", "editors", "member", &subject)
        .await
        .unwrap();
    provider
        .set_relationship_subject(
            &policy, "file", "report", "approved", 3, "group", "editors", "member",
        )
        .await
        .unwrap();
    assert!(provider
        .verify_access(&policy, "file", "report", "read", reader)
        .await
        .unwrap());
    let first_decision = provider
        .create_access_decision(&policy, "file", "report", "read", reader)
        .await
        .unwrap()
        .unwrap();
    let second_decision = provider
        .create_access_decision(&policy, "file", "report", "read", reader)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        first_decision, second_decision,
        "each signed submission must have its own decision"
    );
    provider
        .set_relationship_subject(
            &policy,
            "file",
            "report",
            "suspended_by",
            2,
            "file",
            "suspensions",
            "",
        )
        .await
        .unwrap();
    provider
        .register_object(&bearer, &policy, "file", "suspensions", &[])
        .await
        .unwrap();
    assert_eq!(
        provider
            .query_object_owner(&policy, "file", "suspensions")
            .await
            .unwrap(),
        (true, owner_did.clone()),
    );
    provider
        .set_relationship(&bearer, &policy, "file", "suspensions", "blocked", &subject)
        .await
        .unwrap();
    assert!(
        !provider
            .verify_access(&policy, "file", "report", "read", reader)
            .await
            .unwrap(),
        "cross-object exclusions must override the reader grant"
    );
    assert!(
        provider
            .create_access_decision(&policy, "file", "report", "read", reader)
            .await
            .is_err(),
        "a revoked actor must not obtain a decision"
    );
    assert!(provider
        .verify_access(&policy, "file", "report", "read", &owner_did)
        .await
        .unwrap());
    let document_acp = VeraDocumentACP::new(provider.clone());
    let identity = Identity::authenticated(identity::Did::new(reader).unwrap());
    assert!(!document_acp
        .check_doc_access(
            &identity,
            DocumentPermission::Read,
            &policy,
            "file",
            "report"
        )
        .await
        .unwrap());
    provider
        .delete_relationship(&bearer, &policy, "file", "suspensions", "blocked", &subject)
        .await
        .unwrap();
    assert!(document_acp
        .check_doc_access(
            &identity,
            DocumentPermission::Read,
            &policy,
            "file",
            "report"
        )
        .await
        .unwrap());
    provider
        .delete_relationship(&bearer, &policy, "group", "editors", "member", &subject)
        .await
        .unwrap();
    assert!(!document_acp
        .check_doc_access(
            &identity,
            DocumentPermission::Read,
            &policy,
            "file",
            "report"
        )
        .await
        .unwrap());
    assert!(provider
        .create_access_decision(&policy, "file", "report", "read", reader)
        .await
        .is_err());
    provider
        .set_relationship(&bearer, &policy, "group", "editors", "member", &subject)
        .await
        .unwrap();
    let specification = r#"spec: defra
name: files
description: Team-managed file access
meta:
  purpose: consumer conformance
  revision: one
resources:
  - name: team
    relations:
      - name: editor
        types: [actor]
    permissions:
      - name: read
      - name: update
      - name: delete
      - name: write
  - name: file
    relations:
      - name: writer
        types: [team->editor]
    permissions:
      - name: read
        expr: writer
      - name: update
      - name: delete
      - name: write
        expr: writer
"#;
    let spec_policy = provider.create_policy(specification, None).await.unwrap();
    let stored = provider
        .query_policy(&format!("0x{spec_policy}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.id, spec_policy);
    assert_eq!(stored.name, "files");
    assert_eq!(stored.raw_policy.as_deref(), Some(specification));
    let compiled = document_acp
        .get_policy(&spec_policy)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(compiled.name, "files");
    assert_eq!(compiled.description, "Team-managed file access");
    assert_eq!(compiled.attributes["purpose"], "consumer conformance");
    assert!(compiled.get_relation("team", "editor").is_some());
    assert!(provider
        .register_object(&bearer, &spec_policy, "actor", reader, &[])
        .await
        .is_err());
    provider
        .register_object(&bearer, &spec_policy, "team", EDITORS, &[])
        .await
        .unwrap();
    provider
        .register_object(&bearer, &spec_policy, "file", "report", &[])
        .await
        .unwrap();
    provider
        .set_relationship_subject(
            &spec_policy,
            "file",
            "report",
            "writer",
            3,
            "team",
            EDITORS,
            "editor",
        )
        .await
        .unwrap();
    assert!(!document_acp
        .check_doc_access(
            &identity,
            DocumentPermission::Read,
            &spec_policy,
            "file",
            "report"
        )
        .await
        .unwrap());
    provider
        .set_relationship(&bearer, &spec_policy, "team", EDITORS, "editor", &subject)
        .await
        .unwrap();
    assert!(document_acp
        .check_doc_access(
            &identity,
            DocumentPermission::Read,
            &spec_policy,
            "file",
            "report"
        )
        .await
        .unwrap());
    Permissions {
        document_acp,
        identity,
        policy,
        spec_policy,
        bearer,
        subject,
        owner_did,
    }
}

use acp::DocumentACP;
use acp::Identity;
use acp::LocalDocumentACP;
use acp::MemoryAcpStore;
use db::merge::acp_merge_handler::*;
use db::merge::merge_handler::hook::CompositeFrame;
use db::merge::merge_handler::hook::CompositeMergeHook;
use defra_core::merge::BlockMetadata;
use defra_core::merge::MergeOutcome;
use identity::Did;
use schema::CollectionVersion;
use std::sync::Arc;

const OWNER: &str = "did:key:z6Mkowner";
const ATTACKER: &str = "did:key:z6Mkattacker";
const NODE: &str = "did:key:z6Mknode";

fn protected_collection() -> CollectionVersion {
    crate::common::schema::parsed(
        r#"type Users @policy(id: "policy-1", resource: "users") { name: String }"#,
    )
}

fn protected_collection_id() -> &'static str {
    static ID: regolith::sync::Lazy<String> =
        regolith::sync::Lazy::new(|| protected_collection().collection_id);
    &ID
}

fn hook(strict: bool) -> AcpCompositeMergeHook {
    hook_with_acp(
        strict,
        Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new()))),
    )
}

fn hook_with_acp(strict: bool, acp: Arc<LocalDocumentACP>) -> AcpCompositeMergeHook {
    let hook = AcpCompositeMergeHook::new(Some(Identity::Authenticated(Did::new(NODE).unwrap())));
    hook.set_document_acp(acp);
    hook.set_strict_replicated_doc_access(strict);
    hook
}

async fn registered_acp() -> Arc<LocalDocumentACP> {
    let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
    acp.register_doc_object(&Did::new(OWNER).unwrap(), "policy-1", "users", "doc1", &[])
        .await
        .unwrap();
    acp
}

async fn grant(acp: &LocalDocumentACP, target: &str, relation: &str) {
    acp.add_actor_relationship(
        &Did::new(OWNER).unwrap(),
        &Did::new(target).unwrap(),
        "policy-1",
        "users",
        "doc1",
        relation,
        &[],
    )
    .await
    .unwrap();
}

fn did(signer: &str) -> Did {
    Did::new(signer).unwrap()
}

fn update(signer: Option<&Did>) -> CompositeFrame<'_> {
    CompositeFrame {
        is_genesis: false,
        status: 1,
        signer,
    }
}

fn delete(signer: Option<&Did>) -> CompositeFrame<'_> {
    CompositeFrame {
        status: 2,
        ..update(signer)
    }
}

async fn judge(hook: &AcpCompositeMergeHook, frame: CompositeFrame<'_>) -> Option<MergeOutcome> {
    hook.on_protected_update("doc1", &protected_collection(), frame)
        .await
        .unwrap()
}

#[test]
fn local_acp_allows_unregistered_encrypted_document() {
    workers::block_on(async {
        let result = hook(false)
            .on_encrypted_link(
                "doc1",
                &protected_collection(),
                &BlockMetadata::normal(
                    "doc1",
                    protected_collection_id(),
                    "creator",
                    Some("peer"),
                    false,
                ),
            )
            .await
            .unwrap();

        assert_eq!(result, None);
    })
    .unwrap()
}

#[test]
fn strict_acp_retries_unregistered_encrypted_document() {
    workers::block_on(async {
        let result = hook(true)
            .on_encrypted_link(
                "doc1",
                &protected_collection(),
                &BlockMetadata::normal(
                    "doc1",
                    protected_collection_id(),
                    "creator",
                    Some("peer"),
                    false,
                ),
            )
            .await
            .unwrap();

        assert_eq!(
            result,
            Some(MergeOutcome::retryable_skip(
                "encrypted replicated document is not yet registered in local ACP",
            ))
        );
    })
    .unwrap()
}

#[test]
fn update_to_unregistered_document_is_not_judged() {
    workers::block_on(async {
        assert_eq!(
            judge(&hook(false), update(Some(&did(ATTACKER)))).await,
            None
        );
        assert_eq!(judge(&hook(false), update(None)).await, None);
    })
    .unwrap()
}

#[test]
fn genesis_is_not_judged() {
    workers::block_on(async {
        let hook = hook_with_acp(false, registered_acp().await);
        let attacker = did(ATTACKER);
        let genesis = CompositeFrame {
            is_genesis: true,
            ..update(Some(&attacker))
        };

        assert_eq!(judge(&hook, genesis).await, None);
    })
    .unwrap()
}

#[test]
fn update_signed_without_update_permission_is_rejected() {
    workers::block_on(async {
        let hook = hook_with_acp(false, registered_acp().await);

        assert_eq!(
            judge(&hook, update(Some(&did(ATTACKER)))).await,
            Some(MergeOutcome::rejected(format!(
                "signer {ATTACKER} lacks update permission on protected document doc1"
            )))
        );
    })
    .unwrap()
}

#[test]
fn update_signed_by_owner_merges() {
    workers::block_on(async {
        let hook = hook_with_acp(false, registered_acp().await);

        assert_eq!(judge(&hook, update(Some(&did(OWNER)))).await, None);
    })
    .unwrap()
}

#[test]
fn update_signed_by_grantee_merges() {
    workers::block_on(async {
        let acp = registered_acp().await;
        grant(&acp, ATTACKER, "updater").await;
        let hook = hook_with_acp(false, acp);

        assert_eq!(judge(&hook, update(Some(&did(ATTACKER)))).await, None);
    })
    .unwrap()
}

#[test]
fn update_signed_by_node_identity_merges() {
    workers::block_on(async {
        let hook = hook_with_acp(false, registered_acp().await);

        assert_eq!(judge(&hook, update(Some(&did(NODE)))).await, None);
    })
    .unwrap()
}

#[test]
fn unsigned_update_is_rejected() {
    workers::block_on(async {
        let hook = hook_with_acp(false, registered_acp().await);

        assert_eq!(
            judge(&hook, update(None)).await,
            Some(MergeOutcome::rejected(
                "signer unsigned lacks update permission on protected document doc1"
            ))
        );
    })
    .unwrap()
}

#[test]
fn delete_requires_delete_permission() {
    workers::block_on(async {
        let acp = registered_acp().await;
        grant(&acp, ATTACKER, "updater").await;
        let hook = hook_with_acp(false, acp.clone());

        assert_eq!(
            judge(&hook, delete(Some(&did(ATTACKER)))).await,
            Some(MergeOutcome::rejected(format!(
                "signer {ATTACKER} lacks delete permission on protected document doc1"
            )))
        );

        grant(&acp, ATTACKER, "deleter").await;
        assert_eq!(judge(&hook, delete(Some(&did(ATTACKER)))).await, None);
    })
    .unwrap()
}

#[test]
fn strict_acp_judges_updates() {
    workers::block_on(async {
        let hook = hook_with_acp(true, registered_acp().await);

        assert!(hook.guards_protected_updates());
        assert_eq!(
            judge(&hook, update(Some(&did(ATTACKER)))).await,
            Some(MergeOutcome::rejected(format!(
                "signer {ATTACKER} lacks update permission on protected document doc1"
            )))
        );
    })
    .unwrap()
}

#[test]
fn local_acp_guards_updates_only_once_document_acp_is_wired() {
    workers::block_on(async {
        let unwired = AcpCompositeMergeHook::new(None);
        assert!(!unwired.guards_protected_updates());
        assert!(hook(false).guards_protected_updates());
    })
    .unwrap()
}

#[test]
fn strict_acp_registers_owner_only_for_a_did_creator() {
    let hook = hook(true);
    let collection = protected_collection();

    let peer_id = BlockMetadata::normal(
        "doc1",
        protected_collection_id(),
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        Some("peer"),
        false,
    );
    assert!(hook
        .post_commit_action("doc1", &collection, &peer_id, Vec::new())
        .is_none());

    let did = BlockMetadata::normal(
        "doc1",
        protected_collection_id(),
        "did:key:z6MkOwner",
        Some("peer"),
        false,
    );
    assert!(hook
        .post_commit_action("doc1", &collection, &did, Vec::new())
        .is_some());
}

// These tests exercise strict merge semantics without a running Vera:
// LocalDocumentACP supplies the authorization decisions, not the merge rules.
#[test]
fn strict_acp_requires_the_signers_permission_even_for_the_local_node() {
    workers::block_on(async {
        let acp = registered_acp().await;
        grant(&acp, NODE, "reader").await;
        let hook = hook_with_acp(true, acp.clone());
        for signer in [ATTACKER, NODE, "unsigned"] {
            let named = (signer != "unsigned").then(|| did(signer));
            for (frame, permission) in [
                (update(named.as_ref()), "update"),
                (delete(named.as_ref()), "delete"),
            ] {
                assert_eq!(
                    judge(&hook, frame).await,
                    Some(MergeOutcome::rejected(format!(
                        "signer {signer} lacks {permission} permission on protected document doc1"
                    )))
                );
            }
        }
        // The receiver may read, but that is never evidence of write authority.
        assert_eq!(
            hook.on_protected_composite(
                "doc1",
                &protected_collection(),
                &BlockMetadata::normal(
                    "doc1",
                    protected_collection_id(),
                    OWNER,
                    Some("peer"),
                    false
                ),
            )
            .await
            .unwrap(),
            None
        );

        for signer in [OWNER, ATTACKER, NODE] {
            if signer != OWNER {
                grant(&acp, signer, "updater").await;
                assert_eq!(judge(&hook, update(Some(&did(signer)))).await, None);
                assert!(matches!(
                    judge(&hook, delete(Some(&did(signer)))).await,
                    Some(MergeOutcome::Rejected { .. })
                ));
                grant(&acp, signer, "deleter").await;
            }
            assert_eq!(judge(&hook, update(Some(&did(signer)))).await, None);
            assert_eq!(judge(&hook, delete(Some(&did(signer)))).await, None);
        }
    })
    .unwrap()
}

#[test]
fn strict_acp_retries_updates_until_registration_is_visible() {
    workers::block_on(async {
        let hook = hook(true);
        assert_eq!(
            judge(&hook, update(Some(&did(OWNER)))).await,
            Some(MergeOutcome::retryable_skip(
                "replicated protected document is not yet registered in local ACP"
            ))
        );
        assert_eq!(
            judge(
                &hook,
                CompositeFrame {
                    is_genesis: true,
                    ..update(Some(&did(OWNER)))
                }
            )
            .await,
            None
        );
    })
    .unwrap()
}

#[test]
fn branchable_merge_accepts_the_registered_document_before_collection_fallback() {
    workers::block_on(async {
        let acp = registered_acp().await;
        grant(&acp, NODE, "reader").await;
        let hook = hook_with_acp(true, acp);
        let mut collection = protected_collection();
        collection.is_branchable = true;
        let metadata = BlockMetadata::normal(
            "doc1",
            &collection.collection_id,
            OWNER,
            Some("peer"),
            false,
        );

        assert_eq!(
            hook.on_protected_composite("doc1", &collection, &metadata)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            hook.on_encrypted_link("doc1", &collection, &metadata)
                .await
                .unwrap(),
            None
        );
    })
    .unwrap()
}

#[test]
fn strict_acp_writer_permission_does_not_replace_receiver_read_permission() {
    workers::block_on(async {
        let hook = hook_with_acp(true, registered_acp().await);
        assert_eq!(judge(&hook, update(Some(&did(OWNER)))).await, None);
        assert_eq!(
            hook.on_protected_composite(
                "doc1",
                &protected_collection(),
                &BlockMetadata::normal(
                    "doc1",
                    protected_collection_id(),
                    OWNER,
                    Some("peer"),
                    false
                ),
            )
            .await
            .unwrap(),
            Some(MergeOutcome::retryable_skip(
                "replicated protected document is not yet readable by local node"
            ))
        );
    })
    .unwrap()
}

#[test]
fn an_already_registered_replica_is_not_registered_again() {
    workers::block_on(async {
        let hook = hook_with_acp(true, registered_acp().await);
        let action = hook
            .post_commit_action(
                "doc1",
                &protected_collection(),
                &BlockMetadata::normal(
                    "doc1",
                    protected_collection_id(),
                    OWNER,
                    Some("peer"),
                    false,
                ),
                Vec::new(),
            )
            .expect("a protected replica registration");

        action.run().await.unwrap();
    })
    .unwrap()
}

/// A provider that keeps the relationships each registration carries.
#[derive(Default)]
struct Recording {
    registered: regolith::sync::SegQueue<(String, Vec<acp::DerivedRelationship>)>,
}

impl Recording {
    /// The registrations made since the last call, in order.
    fn take_registered(&self) -> Vec<(String, Vec<acp::DerivedRelationship>)> {
        std::iter::from_fn(|| self.registered.pop()).collect()
    }
}

#[async_trait::async_trait]
impl DocumentACP for Recording {
    async fn register_doc_object(
        &self,
        identity: &Did,
        _: &str,
        _: &str,
        _: &str,
        relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        self.registered
            .push((identity.to_string(), relationships.to_vec()));
        Ok(())
    }

    async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> acp::Result<bool> {
        Ok(false)
    }

    async fn check_doc_access(
        &self,
        _: &Identity,
        _: acp::DocumentPermission,
        _: &str,
        _: &str,
        _: &str,
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn add_actor_relationship(
        &self,
        _: &Did,
        _: &Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _: &Did,
        _: &Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
        Ok(())
    }
}

#[test]
fn strict_acp_registers_a_replicated_document_with_its_derived_relationships() {
    workers::block_on(async {
        let acp = Arc::new(Recording::default());
        let hook =
            AcpCompositeMergeHook::new(Some(Identity::Authenticated(Did::new(NODE).unwrap())));
        hook.set_document_acp(acp.clone());
        hook.set_strict_replicated_doc_access(true);
        let derived = vec![acp::DerivedRelationship {
            relation: "author".into(),
            target_resource: "author".into(),
            target_doc_id: "bae-mike".into(),
        }];
        let creator = BlockMetadata::normal("doc1", "col1", OWNER, Some("peer"), false);
        hook.post_commit_action("doc1", &protected_collection(), &creator, derived.clone())
            .expect("a registration")
            .run()
            .await
            .expect("registered");
        assert_eq!(acp.take_registered(), vec![(OWNER.to_owned(), derived)]);
    })
    .unwrap()
}

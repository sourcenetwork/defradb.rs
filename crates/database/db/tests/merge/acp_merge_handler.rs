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

/// A strict node is one in Vera mode, so its provider answers as Vera does
/// ([`OnVera`]); a node that is not strict asks the local engine as it is.
fn hook_with_acp(strict: bool, acp: Arc<LocalDocumentACP>) -> AcpCompositeMergeHook {
    if strict {
        return hook_on_vera(acp, &[]);
    }
    let hook = AcpCompositeMergeHook::new(Some(Identity::Authenticated(Did::new(NODE).unwrap())));
    hook.set_document_acp(acp);
    hook
}

/// A strict hook on a Vera provider that records `unowned` as documents
/// whose signed first block states they have no owner.
fn hook_on_vera(acp: Arc<LocalDocumentACP>, unowned: &[&str]) -> AcpCompositeMergeHook {
    let hook = AcpCompositeMergeHook::new(Some(Identity::Authenticated(Did::new(NODE).unwrap())));
    hook.set_document_acp(Arc::new(OnVera {
        local: acp,
        unowned: unowned.iter().map(|doc| (*doc).to_owned()).collect(),
    }));
    hook.set_strict_replicated_doc_access(true);
    hook
}

/// The local engine's registrations and grants, answered as a node in Vera
/// mode answers: an object with no registration waits for one, unless the
/// node recorded that its first block states it has no owner.
struct OnVera {
    local: Arc<LocalDocumentACP>,
    unowned: Vec<String>,
}

#[async_trait::async_trait]
impl DocumentACP for OnVera {
    fn vera_mode(&self) -> bool {
        true
    }

    async fn document_registration(
        &self,
        policy: &str,
        resource: &str,
        object: &str,
    ) -> acp::Result<acp::DocumentRegistration> {
        Ok(if self.unowned.iter().any(|doc| doc == object) {
            acp::DocumentRegistration::Public
        } else if self
            .local
            .is_doc_registered(policy, resource, object)
            .await?
        {
            acp::DocumentRegistration::Live
        } else {
            acp::DocumentRegistration::Awaited
        })
    }

    async fn register_doc_object(
        &self,
        identity: &Did,
        policy: &str,
        resource: &str,
        object: &str,
        relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        self.local
            .register_doc_object(identity, policy, resource, object, relationships)
            .await
    }

    async fn is_doc_registered(
        &self,
        policy: &str,
        resource: &str,
        object: &str,
    ) -> acp::Result<bool> {
        Ok(!self.unowned.iter().any(|doc| doc == object)
            && self
                .local
                .is_doc_registered(policy, resource, object)
                .await?)
    }

    async fn check_doc_access(
        &self,
        identity: &Identity,
        permission: acp::DocumentPermission,
        policy: &str,
        resource: &str,
        object: &str,
    ) -> acp::Result<bool> {
        if !self
            .local
            .is_doc_registered(policy, resource, object)
            .await?
        {
            return Ok(self.unowned.iter().any(|doc| doc == object));
        }
        self.local
            .check_doc_access(identity, permission, policy, resource, object)
            .await
    }

    async fn add_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        policy: &str,
        resource: &str,
        object: &str,
        relation: &str,
        context: &[String],
    ) -> acp::Result<bool> {
        self.local
            .add_actor_relationship(
                requestor, target, policy, resource, object, relation, context,
            )
            .await
    }

    async fn delete_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        policy: &str,
        resource: &str,
        object: &str,
        relation: &str,
        context: &[String],
    ) -> acp::Result<bool> {
        self.local
            .delete_actor_relationship(
                requestor, target, policy, resource, object, relation, context,
            )
            .await
    }

    async fn unregister_doc_object(
        &self,
        policy: &str,
        resource: &str,
        object: &str,
    ) -> acp::Result<()> {
        self.local
            .unregister_doc_object(policy, resource, object)
            .await
    }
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
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn transactional_local_acp_waits_for_genesis() {
    workers::block_on(async {
        let store = acp::PersistentZanzibarStore::from_store(Arc::new(
            storage::RegolithStore::in_memory().unwrap(),
        ));
        let local = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(store)));
        let hook =
            AcpCompositeMergeHook::new(Some(Identity::Authenticated(Did::new(NODE).unwrap())));
        hook.set_document_acp(local);
        assert!(hook
            .awaits_genesis("doc1", &protected_collection())
            .await
            .unwrap());
    })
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
                false,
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
                false,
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
fn local_acp_update_to_public_document_is_not_judged() {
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
        let acp = registered_acp().await;
        grant(&acp, NODE, "updater").await;
        let hook = hook_with_acp(false, acp);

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
                false,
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
            hook.on_protected_composite("doc1", &collection, &metadata, false)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            hook.on_encrypted_link("doc1", &collection, &metadata, false)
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
                false,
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

fn metadata() -> BlockMetadata<'static> {
    BlockMetadata::normal(
        "doc1",
        protected_collection_id(),
        OWNER,
        Some("peer"),
        false,
    )
}

/// A node with document ACP takes only signed documents into a collection
/// under a policy, in Vera mode and with local ACP alike. A collection under
/// no policy, or a node without document ACP, takes unsigned ones.
#[test]
fn a_node_with_document_acp_refuses_unsigned_documents_of_a_policy_collection() {
    let collection = protected_collection();
    let mut open = protected_collection();
    open.policy = None;
    assert!(hook(true).refuses_unsigned(&collection));
    assert!(!hook(true).refuses_unsigned(&open));
    assert!(hook(false).refuses_unsigned(&collection));
    assert!(!hook(false).refuses_unsigned(&open));
    assert!(!AcpCompositeMergeHook::new(None).refuses_unsigned(&collection));
}

#[test]
fn local_acp_requires_the_signers_permission_even_for_the_local_node() {
    workers::block_on(async {
        let acp = registered_acp().await;
        grant(&acp, NODE, "reader").await;
        let hook = hook_with_acp(false, acp);
        for (frame, permission) in [
            (update(Some(&did(NODE))), "update"),
            (delete(Some(&did(NODE))), "delete"),
        ] {
            assert_eq!(
                judge(&hook, frame).await,
                Some(MergeOutcome::rejected(format!(
                    "signer {NODE} lacks {permission} permission on protected document doc1"
                )))
            );
        }
    })
    .unwrap()
}

/// A branchable collection whose own object `NODE` registered.
async fn branchable(acp: &LocalDocumentACP) -> CollectionVersion {
    let mut collection = protected_collection();
    collection.is_branchable = true;
    acp.register_doc_object(
        &did(NODE),
        "policy-1",
        "users",
        &collection.collection_id,
        &[],
    )
    .await
    .unwrap();
    collection
}

fn waits() -> Option<MergeOutcome> {
    Some(MergeOutcome::retryable_skip(
        "replicated protected document is not yet registered in local ACP",
    ))
}

/// A document with no owner, in a branchable collection whose own
/// registration is live, has no registration of its own: the collection's
/// decides for it, at the gates that admit it and at the write check on its
/// updates alike. An update passes on its signer's update permission on the
/// collection object, and is rejected without it.
#[test]
fn a_live_collection_decides_for_a_document_with_no_owner_and_for_its_updates() {
    workers::block_on(async {
        let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        let collection = branchable(&acp).await;
        acp.add_actor_relationship(
            &did(NODE),
            &did(OWNER),
            "policy-1",
            "users",
            &collection.collection_id,
            "updater",
            &[],
        )
        .await
        .unwrap();
        let hook = hook_on_vera(acp, &["doc1"]);
        let metadata = BlockMetadata::normal(
            "doc1",
            &collection.collection_id,
            OWNER,
            Some("peer"),
            false,
        );
        assert_eq!(
            hook.on_protected_composite("doc1", &collection, &metadata, false)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            hook.on_encrypted_link("doc1", &collection, &metadata, false)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            hook.on_protected_update("doc1", &collection, update(Some(&did(OWNER))))
                .await
                .unwrap(),
            None,
            "the signer may update the collection"
        );
        assert_eq!(
            hook.on_protected_update("doc1", &collection, update(Some(&did(ATTACKER))))
                .await
                .unwrap(),
            Some(MergeOutcome::rejected(format!(
                "signer {ATTACKER} lacks update permission on collection {}, which decides for \
                 document doc1 with no registration of its own",
                collection.collection_id
            )))
        );
        assert!(matches!(
            hook.on_protected_update("doc1", &collection, update(None))
                .await
                .unwrap(),
            Some(MergeOutcome::Rejected { .. })
        ));
    })
    .unwrap()
}

/// A document that waits for its creator's registration is not admitted on
/// its branchable collection's live registration, and neither is an update
/// to it, whatever its signer holds on the collection: the collection does
/// not stand in for the owner the document will have.
#[test]
fn a_live_collection_does_not_stand_in_for_a_document_awaiting_its_registration() {
    workers::block_on(async {
        let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        let collection = branchable(&acp).await;
        let hook = hook_on_vera(acp, &[]);
        let metadata = BlockMetadata::normal(
            "doc1",
            &collection.collection_id,
            OWNER,
            Some("peer"),
            false,
        );
        assert_eq!(
            hook.on_protected_composite("doc1", &collection, &metadata, false)
                .await
                .unwrap(),
            waits()
        );
        assert!(hook
            .on_encrypted_link("doc1", &collection, &metadata, false)
            .await
            .unwrap()
            .is_some());
        for signer in [did(NODE), did(OWNER)] {
            assert_eq!(
                hook.on_protected_update("doc1", &collection, update(Some(&signer)))
                    .await
                    .unwrap(),
                waits(),
                "an update with neither registration behind it waits"
            );
        }
    })
    .unwrap()
}

/// A document with no owner, in a collection with no registration of its
/// own, is public to the strict gates: it is admitted, and every signed
/// update to it passes.
#[test]
fn a_document_with_no_owner_is_public_to_the_strict_gates() {
    workers::block_on(async {
        let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        let hook = hook_on_vera(acp, &["doc1"]);
        let collection = protected_collection();
        assert_eq!(
            hook.on_protected_composite("doc1", &collection, &metadata(), false)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            hook.on_encrypted_link("doc1", &collection, &metadata(), false)
                .await
                .unwrap(),
            None
        );
        assert_eq!(judge(&hook, update(Some(&did(ATTACKER)))).await, None);
        assert_eq!(judge(&hook, delete(Some(&did(ATTACKER)))).await, None);
    })
    .unwrap()
}

/// After a merge into a document that has no owner, a strict node registers
/// nobody for it: not the carrier's creator, not the signer of the change.
#[test]
fn strict_acp_registers_nobody_for_a_document_with_no_owner() {
    workers::block_on(async {
        let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        let hook = hook_on_vera(acp.clone(), &["doc1"]);
        hook.post_commit_action("doc1", &protected_collection(), &metadata(), Vec::new())
            .expect("an action")
            .run()
            .await
            .expect("nothing to register");
        assert!(!acp
            .is_doc_registered("policy-1", "users", "doc1")
            .await
            .unwrap());

        let awaited = hook_on_vera(acp.clone(), &[]);
        awaited
            .post_commit_action("doc1", &protected_collection(), &metadata(), Vec::new())
            .expect("an action")
            .run()
            .await
            .expect("registered");
        assert!(
            acp.is_doc_registered("policy-1", "users", "doc1")
                .await
                .unwrap(),
            "a document awaiting its registration is registered to its creator"
        );
    })
    .unwrap()
}

/// The genesis that states its document has no owner is admitted before
/// the transaction that merges it records the statement; the same genesis
/// without the statement waits for a registration.
#[test]
fn a_genesis_that_states_no_owner_is_admitted_before_its_record_exists() {
    workers::block_on(async {
        let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        let hook = hook_on_vera(acp, &[]);
        let collection = protected_collection();
        for (no_owner, expected) in [(true, None), (false, waits())] {
            assert_eq!(
                hook.on_protected_composite("doc1", &collection, &metadata(), no_owner)
                    .await
                    .unwrap(),
                expected
            );
        }
        assert_eq!(
            hook.on_encrypted_link("doc1", &collection, &metadata(), true)
                .await
                .unwrap(),
            None
        );
        assert!(hook.awaits_genesis("doc1", &collection).await.unwrap());
    })
    .unwrap()
}

/// Registration lag: a document its provider never registered is never
/// public by absence under strict access, and its creator's registration
/// lets it through.
#[test]
fn strict_acp_holds_a_never_registered_document_until_its_registration_is_visible() {
    workers::block_on(async {
        let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        let hook = hook_with_acp(true, acp.clone());
        let collection = protected_collection();
        let waits = Some(MergeOutcome::retryable_skip(
            "replicated protected document is not yet registered in local ACP",
        ));
        assert_eq!(judge(&hook, update(None)).await, waits);
        assert_eq!(
            hook.on_protected_composite("doc1", &collection, &metadata(), false)
                .await
                .unwrap(),
            waits
        );
        assert_eq!(
            hook.on_encrypted_link("doc1", &collection, &metadata(), false)
                .await
                .unwrap(),
            Some(MergeOutcome::retryable_skip(
                "encrypted replicated document is not yet registered in local ACP",
            ))
        );

        acp.register_doc_object(&did(OWNER), "policy-1", "users", "doc1", &[])
            .await
            .unwrap();
        grant(&acp, NODE, "reader").await;
        assert_eq!(judge(&hook, update(Some(&did(OWNER)))).await, None);
        assert!(matches!(
            judge(&hook, update(None)).await,
            Some(MergeOutcome::Rejected { .. })
        ));
        assert_eq!(
            hook.on_protected_composite("doc1", &collection, &metadata(), false)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            hook.on_encrypted_link("doc1", &collection, &metadata(), false)
                .await
                .unwrap(),
            None
        );
    })
    .unwrap()
}

/// A provider that keeps archived objects: `doc1` is archived, the
/// collection object live, and every check grants.
struct Archived;

#[async_trait::async_trait]
impl DocumentACP for Archived {
    async fn document_registration(
        &self,
        _: &str,
        _: &str,
        object: &str,
    ) -> acp::Result<acp::DocumentRegistration> {
        Ok(if object == "doc1" {
            acp::DocumentRegistration::Closed
        } else {
            acp::DocumentRegistration::Live
        })
    }

    async fn register_doc_object(
        &self,
        _: &Did,
        _: &str,
        _: &str,
        _: &str,
        _: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        Ok(())
    }

    async fn is_doc_registered(&self, _: &str, _: &str, object: &str) -> acp::Result<bool> {
        Ok(object != "doc1")
    }

    async fn is_doc_unregistered(&self, _: &str, _: &str, _: &str) -> acp::Result<bool> {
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
        Ok(true)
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

/// An archived document of a branchable collection stays closed to the
/// strict gates although the collection's own object is live: the
/// collection decides only for a document never registered.
#[test]
fn an_archived_document_is_not_reopened_by_its_live_collection() {
    workers::block_on(async {
        let hook =
            AcpCompositeMergeHook::new(Some(Identity::Authenticated(Did::new(NODE).unwrap())));
        hook.set_document_acp(Arc::new(Archived));
        hook.set_strict_replicated_doc_access(true);
        let mut collection = protected_collection();
        collection.is_branchable = true;
        let metadata = BlockMetadata::normal(
            "doc1",
            &collection.collection_id,
            OWNER,
            Some("peer"),
            false,
        );
        assert!(matches!(
            hook.on_encrypted_link("doc1", &collection, &metadata, false)
                .await
                .unwrap(),
            Some(MergeOutcome::Skipped {
                terminal: false,
                ..
            })
        ));
        assert!(matches!(
            hook.on_protected_composite("doc1", &collection, &metadata, false)
                .await
                .unwrap(),
            Some(MergeOutcome::Skipped {
                terminal: false,
                ..
            })
        ));
        assert!(matches!(
            hook.on_protected_update("doc1", &collection, update(Some(&did(OWNER))))
                .await
                .unwrap(),
            Some(MergeOutcome::Skipped {
                terminal: false,
                ..
            })
        ));
    })
    .unwrap()
}

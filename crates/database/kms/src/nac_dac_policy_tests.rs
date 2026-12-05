use super::*;
use crate::policy::{DocCollectionInfo, DocCollectionLookup, NodeAcpRead};
use crate::types::{KeyScope, PolicyDecision};
use std::sync::Arc;

struct FakeDac {
    allow: bool,
}
#[async_trait::async_trait]
impl acp::DocumentACP for FakeDac {
    async fn register_doc_object(
        &self,
        _: &identity::Did,
        _: &str,
        _: &str,
        _: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        Ok(())
    }
    async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> acp::Result<bool> {
        Ok(true)
    }
    async fn check_doc_access(
        &self,
        _: &acp::Identity,
        _: acp::DocumentPermission,
        _: &str,
        _: &str,
        _: &str,
    ) -> acp::Result<bool> {
        Ok(self.allow)
    }
    async fn add_actor_relationship(
        &self,
        _: &identity::Did,
        _: &identity::Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> acp::Result<bool> {
        Ok(true)
    }
    async fn delete_actor_relationship(
        &self,
        _: &identity::Did,
        _: &identity::Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> acp::Result<bool> {
        Ok(true)
    }
    async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
        Ok(())
    }
}

struct BranchableDac {
    doc_registered: bool,
    doc_granted: bool,
    collection_registered: bool,
    collection_granted: bool,
    unregistered_public: bool,
}
#[async_trait::async_trait]
impl acp::DocumentACP for BranchableDac {
    fn unregistered_documents_are_public(&self) -> bool {
        self.unregistered_public
    }

    async fn register_doc_object(
        &self,
        _: &identity::Did,
        _: &str,
        _: &str,
        _: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        Ok(())
    }
    async fn is_doc_registered(&self, _: &str, _: &str, object_id: &str) -> acp::Result<bool> {
        Ok((object_id == "col-1" && self.collection_registered)
            || (object_id == "d1" && self.doc_registered))
    }
    async fn check_doc_access(
        &self,
        _: &acp::Identity,
        _: acp::DocumentPermission,
        _: &str,
        _: &str,
        object_id: &str,
    ) -> acp::Result<bool> {
        Ok((object_id == "col-1" && self.collection_granted)
            || (object_id == "d1" && self.doc_granted))
    }
    async fn add_actor_relationship(
        &self,
        _: &identity::Did,
        _: &identity::Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> acp::Result<bool> {
        Ok(true)
    }
    async fn delete_actor_relationship(
        &self,
        _: &identity::Did,
        _: &identity::Did,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &[String],
    ) -> acp::Result<bool> {
        Ok(true)
    }
    async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
        Ok(())
    }
}

struct FakeNac {
    allow: bool,
}
#[async_trait::async_trait]
impl NodeAcpRead for FakeNac {
    async fn check_node_permission(&self, _: &identity::Did, _: &str) -> crate::Result<bool> {
        Ok(self.allow)
    }
}

struct FakeLookup;
#[async_trait::async_trait]
impl DocCollectionLookup for FakeLookup {
    async fn collection_for_doc(&self, _: &str) -> crate::Result<Option<DocCollectionInfo>> {
        Ok(Some(DocCollectionInfo {
            collection_id: "col-1".into(),
            policy_id: "policy-1".into(),
            resource_name: "doc".into(),
            is_branchable: false,
            chunk_collection_ids: vec!["col-1-chunks".into()],
        }))
    }
}

struct BranchableLookup;
#[async_trait::async_trait]
impl DocCollectionLookup for BranchableLookup {
    async fn collection_for_doc(&self, _: &str) -> crate::Result<Option<DocCollectionInfo>> {
        Ok(Some(DocCollectionInfo {
            collection_id: "col-1".into(),
            policy_id: "policy-1".into(),
            resource_name: "doc".into(),
            is_branchable: true,
            chunk_collection_ids: Vec::new(),
        }))
    }
}

fn did(s: &str) -> identity::Did {
    s.parse().unwrap()
}

#[test]
fn doc_scope_allow_when_user_has_dac_grant() {
    workers::block_on(async {
        let policy = NacDacPolicy::new(Arc::new(FakeDac { allow: true }), Arc::new(FakeLookup));
        policy.set_node_acp(Arc::new(FakeNac { allow: true }));
        let decision = policy
            .check_release(
                Some(&did("did:key:zalice")),
                &KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(decision, PolicyDecision::Allow);
    })
    .unwrap()
}

#[test]
fn delegated_release_is_bound_to_the_document_collection() {
    workers::block_on(async {
        let policy = NacDacPolicy::new(Arc::new(FakeDac { allow: true }), Arc::new(FakeLookup));
        let scope = KeyScope::Document {
            doc_id: "d1".into(),
            field: None,
        };
        let actor = did("did:key:zalice");
        let cases = [
            ("col-1", "col-1", PolicyDecision::Allow),
            ("col-1", "col-1-chunks", PolicyDecision::Allow),
            ("col-1-chunks", "col-1-chunks", PolicyDecision::Allow),
            ("col-1-chunks", "col-1", PolicyDecision::Deny),
            ("col-1", "other-collection", PolicyDecision::Deny),
            ("other-collection", "other-collection", PolicyDecision::Deny),
            ("other-collection", "col-1", PolicyDecision::Deny),
        ];
        for (delegated, block, expected) in cases {
            assert_eq!(
                policy
                    .check_delegated_release(&actor, &scope, delegated, block)
                    .await
                    .unwrap(),
                expected,
                "a delegation on {delegated} asking for a block of {block}"
            );
        }
    })
    .unwrap()
}

#[test]
fn doc_scope_deny_when_user_lacks_grant() {
    workers::block_on(async {
        let policy = NacDacPolicy::new(Arc::new(FakeDac { allow: false }), Arc::new(FakeLookup));
        policy.set_node_acp(Arc::new(FakeNac { allow: true }));
        let decision = policy
            .check_release(
                Some(&did("did:key:zalice")),
                &KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(decision, PolicyDecision::Deny);
    })
    .unwrap()
}

#[test]
fn collection_scope_uses_nac() {
    workers::block_on(async {
        let policy = NacDacPolicy::new(Arc::new(FakeDac { allow: false }), Arc::new(FakeLookup));
        policy.set_node_acp(Arc::new(FakeNac { allow: true }));
        let decision = policy
            .check_release(
                Some(&did("did:key:zalice")),
                &KeyScope::Collection {
                    collection_id: "c".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(decision, PolicyDecision::Allow);
    })
    .unwrap()
}

#[test]
fn nac_not_configured_allows_collection() {
    workers::block_on(async {
        let policy = NacDacPolicy::new(Arc::new(FakeDac { allow: false }), Arc::new(FakeLookup));
        // No set_node_acp call.
        let decision = policy
            .check_release(
                Some(&did("did:key:zalice")),
                &KeyScope::Collection {
                    collection_id: "c".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(decision, PolicyDecision::Allow);
    })
    .unwrap()
}

#[test]
fn doc_scope_with_no_actor_uses_anonymous_dac() {
    workers::block_on(async {
        // FakeDac::allow=false means the DAC denies regardless of identity,
        // so this exercises the Anonymous-conversion path on the None branch.
        let policy = NacDacPolicy::new(Arc::new(FakeDac { allow: false }), Arc::new(FakeLookup));
        // NAC unset.
        let decision = policy
            .check_release(
                None,
                &KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(decision, PolicyDecision::Deny);
    })
    .unwrap()
}

#[test]
fn collection_scope_with_nac_set_and_no_actor_denies() {
    workers::block_on(async {
        let policy = NacDacPolicy::new(Arc::new(FakeDac { allow: true }), Arc::new(FakeLookup));
        policy.set_node_acp(Arc::new(FakeNac { allow: true }));
        let decision = policy
            .check_release(
                None,
                &KeyScope::Collection {
                    collection_id: "c".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(decision, PolicyDecision::Deny);
    })
    .unwrap()
}

#[test]
fn doc_scope_no_policy_collection_allows_release() {
    workers::block_on(async {
        // A collection with no DAC policy attached resolves to `None`. With no
        // policy there is no per-document access gate, so release is allowed —
        // matching the legacy decrypt path (no policy check at all).
        struct EmptyLookup;
        #[async_trait::async_trait]
        impl crate::policy::DocCollectionLookup for EmptyLookup {
            async fn collection_for_doc(
                &self,
                _: &str,
            ) -> crate::Result<Option<crate::policy::DocCollectionInfo>> {
                Ok(None)
            }
        }

        let policy = NacDacPolicy::new(Arc::new(FakeDac { allow: false }), Arc::new(EmptyLookup));
        let result = policy
            .check_release(
                Some(&did("did:key:zalice")),
                &KeyScope::Document {
                    doc_id: "no-policy".into(),
                    field: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(result, PolicyDecision::Allow);
    })
    .unwrap()
}

#[test]
fn branchable_public_doc_denies_when_collection_denies() {
    workers::block_on(async {
        let policy = NacDacPolicy::new(
            Arc::new(BranchableDac {
                doc_registered: false,
                doc_granted: false,
                collection_registered: true,
                collection_granted: false,
                unregistered_public: true,
            }),
            Arc::new(BranchableLookup),
        );

        let result = policy
            .check_release(
                Some(&did("did:key:zalice")),
                &KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();

        assert_eq!(result, PolicyDecision::Deny);
    })
    .unwrap()
}

#[test]
fn branchable_explicit_doc_grant_allows_despite_collection_denial() {
    workers::block_on(async {
        let policy = NacDacPolicy::new(
            Arc::new(BranchableDac {
                doc_registered: true,
                doc_granted: true,
                collection_registered: true,
                collection_granted: false,
                unregistered_public: true,
            }),
            Arc::new(BranchableLookup),
        );

        let result = policy
            .check_release(
                Some(&did("did:key:zalice")),
                &KeyScope::Document {
                    doc_id: "d1".into(),
                    field: None,
                },
            )
            .await
            .unwrap();

        assert_eq!(result, PolicyDecision::Allow);
    })
    .unwrap()
}

#[test]
fn private_unregistered_doc_denies_owner_key_release() {
    workers::block_on(async {
        let policy = NacDacPolicy::new(
            Arc::new(BranchableDac {
                doc_registered: false,
                doc_granted: true,
                collection_registered: false,
                collection_granted: false,
                unregistered_public: false,
            }),
            Arc::new(FakeLookup),
        );
        policy.set_node_acp(Arc::new(FakeNac { allow: true }));
        let owner = did("did:key:zalice");
        let scope = KeyScope::Document {
            doc_id: "d1".into(),
            field: None,
        };

        // A prior owner grant cannot make missing registration public, and NAC
        // permission alone does not authorize a document-scoped key.
        for actor in [Some(&owner), None] {
            assert_eq!(
                policy.check_release(actor, &scope).await.unwrap(),
                PolicyDecision::Deny
            );
        }
        assert_eq!(
            policy
                .check_delegated_release(&owner, &scope, "col-1", "col-1")
                .await
                .unwrap(),
            PolicyDecision::Deny
        );
    })
    .unwrap()
}

#[test]
fn private_branchable_doc_inherits_only_live_collection_grant() {
    workers::block_on(async {
        let owner = did("did:key:zalice");
        let scope = KeyScope::Document {
            doc_id: "d1".into(),
            field: Some("name".into()),
        };

        for collection_registered in [true, false] {
            let policy = NacDacPolicy::new(
                Arc::new(BranchableDac {
                    doc_registered: false,
                    doc_granted: false,
                    collection_registered,
                    collection_granted: true,
                    unregistered_public: false,
                }),
                Arc::new(BranchableLookup),
            );
            let expected = if collection_registered {
                PolicyDecision::Allow
            } else {
                PolicyDecision::Deny
            };
            assert_eq!(
                policy.check_release(Some(&owner), &scope).await.unwrap(),
                expected
            );
            assert_eq!(
                policy
                    .check_delegated_release(&owner, &scope, "col-1", "col-1")
                    .await
                    .unwrap(),
                expected
            );
        }
    })
    .unwrap()
}

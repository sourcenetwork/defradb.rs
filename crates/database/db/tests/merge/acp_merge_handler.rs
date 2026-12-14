//! The local engine's judgement of a replicated update to a protected
//! document: only a registered document has anybody to refuse, and then the
//! composite's own signer needs the permission its status asks for.

use acp::DocumentACP;
use acp::Identity;
use acp::LocalDocumentACP;
use acp::MemoryAcpStore;
use db::merge::acp_merge_handler::*;
use db::merge::merge_handler::hook::CompositeFrame;
use db::merge::merge_handler::hook::CompositeMergeHook;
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

fn hook() -> AcpCompositeMergeHook {
    hook_with_acp(Arc::new(LocalDocumentACP::new(Arc::new(
        MemoryAcpStore::new(),
    ))))
}

fn hook_with_acp(acp: Arc<LocalDocumentACP>) -> AcpCompositeMergeHook {
    let hook = AcpCompositeMergeHook::new(Some(Identity::Authenticated(Did::new(NODE).unwrap())));
    hook.set_document_acp(acp);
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
fn update_to_unregistered_document_is_not_judged() {
    workers::block_on(async {
        assert_eq!(judge(&hook(), update(Some(&did(ATTACKER)))).await, None);
        assert_eq!(judge(&hook(), update(None)).await, None);
    })
    .unwrap()
}

#[test]
fn genesis_is_not_judged() {
    workers::block_on(async {
        let hook = hook_with_acp(registered_acp().await);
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
        let hook = hook_with_acp(registered_acp().await);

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
        let hook = hook_with_acp(registered_acp().await);

        assert_eq!(judge(&hook, update(Some(&did(OWNER)))).await, None);
    })
    .unwrap()
}

#[test]
fn update_signed_by_grantee_merges() {
    workers::block_on(async {
        let acp = registered_acp().await;
        grant(&acp, ATTACKER, "updater").await;
        let hook = hook_with_acp(acp);

        assert_eq!(judge(&hook, update(Some(&did(ATTACKER)))).await, None);
    })
    .unwrap()
}

#[test]
fn update_signed_by_node_identity_merges() {
    workers::block_on(async {
        let hook = hook_with_acp(registered_acp().await);

        assert_eq!(judge(&hook, update(Some(&did(NODE)))).await, None);
    })
    .unwrap()
}

#[test]
fn unsigned_update_is_rejected() {
    workers::block_on(async {
        let hook = hook_with_acp(registered_acp().await);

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
        let hook = hook_with_acp(acp.clone());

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
fn local_acp_guards_updates_only_once_document_acp_is_wired() {
    workers::block_on(async {
        let unwired = AcpCompositeMergeHook::new(None);
        assert!(!unwired.guards_protected_updates());
        assert!(hook().guards_protected_updates());
    })
    .unwrap()
}

//! The NAC adapter the HTTP edge decides a caller's DAC bypass through answers
//! from the manager's snapshot of the grants, as the engine does.

use std::sync::Arc;

use defra_http::nac_adapter::NacAdapter;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

/// The first of `permissions`, in order, the adapter refuses `identity`.
async fn first_refused(
    adapter: &NacAdapter,
    identity: &identity::Did,
    permissions: &[acp::nac::NodePermission],
) -> Option<acp::nac::NodePermission> {
    use defra_http::router::NodeAcpOperations;

    for &permission in permissions {
        if !adapter
            .check_permission(identity, permission)
            .await
            .unwrap()
        {
            return Some(permission);
        }
    }
    None
}

/// The edge answers from a snapshot of the grants, and a revocation that has
/// returned is in it: the next check is refused, through the adapter and
/// through the manager itself.
#[test]
fn a_returned_revocation_refuses_the_next_edge_check() {
    use acp::nac::NodePermission::{CollectionGet, DocumentUpdate};

    let pool = workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1))).unwrap();
    let options = storage::RegolithStoreOptions::memory().placed_on(&pool);
    let store =
        Arc::new(storage::RegolithStore::open_with_options("regolith-memory", options).unwrap());
    let nac: Arc<dyn db::NacManagerApi> = Arc::new(db::NacManager::new(
        Arc::new(acp::PersistentZanzibarStore::from_store(Arc::clone(&store))),
        db::NacConfig::new().with_enabled(),
    ));
    let owner = identity::Did::new(OWNER).unwrap();
    let reader = identity::Did::wildcard();
    let adapter = NacAdapter::new(Arc::clone(&nac)).placed_on(Some(&pool));
    workers::block_on(async {
        nac.initialize(Some(&owner)).await.unwrap();
        let both = [CollectionGet, DocumentUpdate];
        for permission in both {
            nac.add_permission_grant(&owner, &reader, permission)
                .await
                .unwrap();
        }
        assert_eq!(first_refused(&adapter, &reader, &both).await, None);

        nac.remove_permission_grant(&owner, &reader, DocumentUpdate)
            .await
            .unwrap();
        assert_eq!(
            first_refused(&adapter, &reader, &both).await,
            Some(DocumentUpdate),
            "the edge still granted a permission whose revocation had returned"
        );
        assert!(!nac.check_permission(&reader, DocumentUpdate).await.unwrap());
        assert!(nac.check_permission(&reader, CollectionGet).await.unwrap());
        // Disabling NAC is a write too: every check passes once it returns.
        let caller = db::NacCaller {
            identity: Some(owner.clone()),
            node: None,
            ..Default::default()
        };
        nac.disable_as(&caller).await.unwrap();
        assert_eq!(first_refused(&adapter, &reader, &both).await, None);
    })
    .unwrap();
    pool.shutdown_blocking().unwrap();
}

/// The edge's snapshot decides every permission ahead of time. Across the
/// grant sets the edge tests cover, and admin, all-actors and NAC-off states,
/// its answer for every identity and every permission is the engine's, and so
/// is the first refusal of the edge's batched check.
#[test]
fn the_snapshot_decides_every_permission_as_the_engine_does() {
    use acp::nac::NodePermission::{self, CollectionGet, DocumentUpdate};

    let pool = workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1))).unwrap();
    let options = storage::RegolithStoreOptions::memory().placed_on(&pool);
    let store =
        Arc::new(storage::RegolithStore::open_with_options("regolith-memory", options).unwrap());
    let zanzibar = Arc::new(acp::PersistentZanzibarStore::from_store(Arc::clone(&store)));
    let nac: Arc<dyn db::NacManagerApi> = Arc::new(db::NacManager::new(
        zanzibar.clone(),
        db::NacConfig::new().with_enabled(),
    ));
    let owner = identity::Did::new(OWNER).unwrap();
    let reader =
        identity::Did::new("did:key:z6MkjchhfUsD6mmvni8mCdXHw216Xrm9bQe2mBH1P5RDjVJG").unwrap();
    let stranger =
        identity::Did::new("did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH").unwrap();
    let everyone = identity::Did::wildcard();
    let adapter = NacAdapter::new(Arc::clone(&nac)).placed_on(Some(&pool));
    let both = [CollectionGet, DocumentUpdate];

    // Every identity's every permission through the manager (the snapshot)
    // against a fresh engine over the same store, and the edge's batched
    // check against the first permission the engine refuses.
    let agree = |stage: &'static str| {
        let nac = Arc::clone(&nac);
        let zanzibar = Arc::clone(&zanzibar);
        let adapter = &adapter;
        let identities = [
            owner.clone(),
            reader.clone(),
            stranger.clone(),
            everyone.clone(),
        ];
        async move {
            let engine = acp::nac::NodeACP::new(zanzibar);
            engine.load().await.unwrap();
            for identity in &identities {
                for &permission in NodePermission::all() {
                    assert_eq!(
                        nac.check_permission(identity, permission).await.unwrap(),
                        engine.check_permission(identity, permission).await.unwrap(),
                        "{stage}: {identity:?} {permission:?}"
                    );
                }
                let mut expected = None;
                for permission in both {
                    if !engine.check_permission(identity, permission).await.unwrap() {
                        expected = Some(permission);
                        break;
                    }
                }
                assert_eq!(
                    first_refused(adapter, identity, &both).await,
                    expected,
                    "{stage}: {identity:?}"
                );
            }
        }
    };

    workers::block_on(async {
        nac.initialize(Some(&owner)).await.unwrap();
        agree("neither").await;
        nac.add_permission_grant(&owner, &reader, DocumentUpdate)
            .await
            .unwrap();
        agree("only update-document").await;
        nac.remove_permission_grant(&owner, &reader, DocumentUpdate)
            .await
            .unwrap();
        nac.add_permission_grant(&owner, &reader, CollectionGet)
            .await
            .unwrap();
        agree("only get-collection").await;
        nac.add_permission_grant(&owner, &reader, DocumentUpdate)
            .await
            .unwrap();
        agree("both").await;
        nac.add_admin(&owner, &stranger).await.unwrap();
        agree("an admin").await;
        nac.add_permission_grant(&owner, &everyone, CollectionGet)
            .await
            .unwrap();
        agree("get-collection for all actors").await;
        let caller = db::NacCaller {
            identity: Some(owner.clone()),
            node: None,
            ..Default::default()
        };
        nac.disable_as(&caller).await.unwrap();
        agree("NAC off").await;
        nac.re_enable_as(&caller).await.unwrap();
        agree("NAC back on").await;
    })
    .unwrap();
    pool.shutdown_blocking().unwrap();
}

//! Tests for Node Access Control (NAC).

use std::sync::Arc;

use acp::{MemoryZanzibarStore, NacStatus, NodeACP, NodePermission};
use identity::Did;

fn test_did() -> Did {
    Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap()
}

fn test_did2() -> Did {
    Did::new("did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH").unwrap()
}

#[test]
fn test_nac_starts_not_configured() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        assert_eq!(nac.status().await, NacStatus::NotConfigured);
        assert!(nac.owner().await.is_none());
    })
    .unwrap()
}

#[test]
fn test_nac_allows_all_when_not_enabled() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let identity = test_did();

        for perm in NodePermission::all() {
            let allowed = nac.check_permission(&identity, *perm).await.unwrap();
            assert!(
                allowed,
                "permission {} should be allowed when NAC not enabled",
                perm
            );
        }
    })
    .unwrap()
}

#[test]
fn test_enable_nac() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        nac.enable(&owner).await.unwrap();

        assert_eq!(nac.status().await, NacStatus::Enabled);
        assert_eq!(nac.owner().await, Some(owner.clone()));
    })
    .unwrap()
}

#[test]
fn test_owner_has_all_permissions() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        nac.enable(&owner).await.unwrap();

        for perm in NodePermission::all() {
            let allowed = nac.check_permission(&owner, *perm).await.unwrap();
            assert!(allowed, "owner should have permission {}", perm);
        }
    })
    .unwrap()
}

#[test]
fn test_non_owner_denied_when_nac_enabled() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        let other = test_did2();
        nac.enable(&owner).await.unwrap();

        let allowed = nac
            .check_permission(&other, NodePermission::DacBypass)
            .await
            .unwrap();
        assert!(!allowed);
    })
    .unwrap()
}

/// Enabling a temporarily disabled NAC is refused and changes nothing: no
/// new owner, still disabled. Only an authorized re-enable turns it back on.
#[test]
fn enabling_a_disabled_nac_is_refused() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);
        let owner = test_did();
        nac.enable(&owner).await.unwrap();
        nac.disable().await.unwrap();

        let stranger = test_did2();
        let refused = nac.enable(&stranger).await.unwrap_err().to_string();
        assert!(refused.contains("re-enable it instead"), "{refused}");
        assert_eq!(nac.status().await, NacStatus::DisabledTemporarily);
        assert!(!nac.is_owner(&stranger).await, "no owner was added");

        nac.re_enable().await.unwrap();
        assert_eq!(nac.status().await, NacStatus::Enabled);
    })
    .unwrap()
}

#[test]
fn test_disable_and_re_enable() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        nac.enable(&owner).await.unwrap();

        nac.disable().await.unwrap();
        assert_eq!(nac.status().await, NacStatus::DisabledTemporarily);

        let other = test_did2();
        let allowed = nac
            .check_permission(&other, NodePermission::DacBypass)
            .await
            .unwrap();
        assert!(allowed);

        nac.re_enable().await.unwrap();
        assert_eq!(nac.status().await, NacStatus::Enabled);

        let allowed = nac
            .check_permission(&other, NodePermission::DacBypass)
            .await
            .unwrap();
        assert!(!allowed);
    })
    .unwrap()
}

#[test]
fn test_add_admin() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        let admin = test_did2();
        nac.enable(&owner).await.unwrap();

        let added = nac.add_admin(&owner, &admin).await.unwrap();
        assert!(added);

        for perm in NodePermission::all() {
            let allowed = nac.check_permission(&admin, *perm).await.unwrap();
            assert!(allowed, "admin should have permission {}", perm);
        }
    })
    .unwrap()
}

#[test]
fn test_remove_admin() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        let admin = test_did2();
        nac.enable(&owner).await.unwrap();

        nac.add_admin(&owner, &admin).await.unwrap();
        let removed = nac.remove_admin(&owner, &admin).await.unwrap();
        assert!(removed);

        let allowed = nac
            .check_permission(&admin, NodePermission::DacBypass)
            .await
            .unwrap();
        assert!(!allowed);
    })
    .unwrap()
}

#[test]
fn test_cannot_remove_owner() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        nac.enable(&owner).await.unwrap();

        let result = nac.remove_admin(&owner, &owner).await;
        assert!(result.is_err());
    })
    .unwrap()
}

#[test]
fn test_purge_nac() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        nac.enable(&owner).await.unwrap();

        nac.purge().await.unwrap();

        assert_eq!(nac.status().await, NacStatus::NotConfigured);
        assert!(nac.owner().await.is_none());
    })
    .unwrap()
}

#[test]
fn test_load_existing_state() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());

        {
            let nac = NodeACP::new(store.clone());
            let owner = test_did();
            nac.enable(&owner).await.unwrap();
        }

        {
            let nac = NodeACP::new(store);
            nac.load().await.unwrap();

            assert_eq!(nac.status().await, NacStatus::Enabled);
            assert_eq!(nac.owner().await, Some(test_did()));
        }
    })
    .unwrap()
}

#[test]
fn test_write_operations_blocked_when_disabled() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        let other = test_did2();
        nac.enable(&owner).await.unwrap();

        nac.disable().await.unwrap();
        assert_eq!(nac.status().await, NacStatus::DisabledTemporarily);

        let result = nac.add_admin(&owner, &other).await;
        assert!(
            result.is_err(),
            "add_admin should be blocked when NAC is disabled"
        );

        let result = nac.remove_admin(&owner, &other).await;
        assert!(
            result.is_err(),
            "remove_admin should be blocked when NAC is disabled"
        );

        let result = nac
            .add_permission_grant(&owner, &other, NodePermission::DacBypass)
            .await;
        assert!(
            result.is_err(),
            "add_permission_grant should be blocked when NAC is disabled"
        );

        let result = nac
            .remove_permission_grant(&owner, &other, NodePermission::DacBypass)
            .await;
        assert!(
            result.is_err(),
            "remove_permission_grant should be blocked when NAC is disabled"
        );

        nac.re_enable().await.unwrap();

        let result = nac.add_admin(&owner, &other).await;
        assert!(result.is_ok(), "add_admin should work when NAC is enabled");
    })
    .unwrap()
}

#[test]
fn test_wildcard_admin_grants_all_permissions() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);

        let owner = test_did();
        let other = test_did2();
        let wildcard = Did::wildcard();

        nac.enable(&owner).await.unwrap();

        let added = nac.add_admin(&owner, &wildcard).await.unwrap();
        assert!(added, "should successfully add wildcard admin");

        let has_perm = nac
            .check_permission(&other, NodePermission::NacStatus)
            .await
            .unwrap();
        assert!(
            has_perm,
            "any identity should have NacStatus after wildcard admin grant"
        );

        let has_perm = nac
            .check_permission(&other, NodePermission::CollectionGet)
            .await
            .unwrap();
        assert!(
            has_perm,
            "any identity should have CollectionGet after wildcard admin grant"
        );
    })
    .unwrap()
}

#[test]
fn test_collection_owner_and_reader_in_write() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let nac = NodeACP::new(store);
        let owner = test_did();
        let alice = test_did2();
        let bob = Did::new("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR").unwrap();
        let col_id = "col-stable-1";

        nac.enable(&owner).await.unwrap();
        nac.record_collection_owner(col_id, &alice).await.unwrap();
        assert!(nac.is_collection_owner(col_id, &alice).await.unwrap());
        assert!(!nac.is_collection_owner(col_id, &bob).await.unwrap());
        assert!(!nac
            .is_collection_owner(col_id, &Did::wildcard())
            .await
            .unwrap());

        assert!(nac
            .store_collection_reader_in_write(col_id, &bob)
            .await
            .unwrap());
        assert!(
            !nac.store_collection_reader_in_write(col_id, &bob)
                .await
                .unwrap(),
            "repeat store returns false (already existed)"
        );
        assert!(nac
            .delete_collection_reader_in_write(col_id, &bob)
            .await
            .unwrap());
        assert!(
            !nac.delete_collection_reader_in_write(col_id, &bob)
                .await
                .unwrap(),
            "repeat delete returns false (not found)"
        );
    })
    .unwrap()
}

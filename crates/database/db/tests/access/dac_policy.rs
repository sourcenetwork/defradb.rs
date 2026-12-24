//! DAC policies through the core: `DB::add_dac_policy_as` and its readers,
//! the one path every edge calls, with Go's checks, order and texts.

use std::sync::Arc;

use acp::MemoryZanzibarStore;
use db::{DacPolicies, NacConfig, NacManager, DB};
use defra_core::RequestContext;
use identity::Did;
use storage::RegolithStore;

const POLICY: &str = r#"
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
      - name: finalize
      - name: update
      - name: delete
"#;
const OWNER_DID: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const STRANGER_DID: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";

fn acting(did: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(did.to_owned()))
}

fn local_db() -> (Arc<DB<RegolithStore>>, Arc<MemoryZanzibarStore>) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let store = Arc::new(MemoryZanzibarStore::new());
    db.set_dac_policies(Arc::new(DacPolicies::local(store.clone())));
    (db, store)
}

#[test]
fn a_node_without_acp_refuses_with_gos_text() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let err = db
            .add_dac_policy_as(&acting(OWNER_DID), POLICY)
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "operation requires ACP, but ACP not available"
        );
    })
    .unwrap()
}

#[test]
fn an_invalid_policy_carries_gos_wrapper_and_the_reason() {
    workers::block_on(async {
        let (db, _) = local_db();
        let err = db
            .add_dac_policy_as(&acting(OWNER_DID), "resources:\n  - name: users\n")
            .await
            .unwrap_err();
        let message = err.to_string();
        assert!(
            message.starts_with("failed to add policy with acp: ")
                && message.contains("name required")
                && message.ends_with(&format!("Type: Local DAC, CreatorID: {OWNER_DID}")),
            "{message}"
        );
    })
    .unwrap()
}

#[test]
fn node_access_is_checked_before_the_creator() {
    workers::block_on(async {
        let (db, _) = local_db();
        let manager = Arc::new(NacManager::new(
            Arc::new(MemoryZanzibarStore::new()),
            NacConfig::new().with_enabled().with_dev_mode(),
        ));
        let owner = super::policy_store::key(1).1;
        manager
            .initialize(Some(&Did::new(&owner).unwrap()))
            .await
            .unwrap();
        db.set_nac_manager(manager);

        for context in [RequestContext::default(), acting(STRANGER_DID)] {
            let err = db.add_dac_policy_as(&context, POLICY).await.unwrap_err();
            assert!(matches!(err, db::Error::NotAuthorized { .. }), "{err}");
        }
        db.add_dac_policy_as(&super::policy_store::signed_by(1), POLICY)
            .await
            .expect("the owner may add policies");
    })
    .unwrap()
}

#[test]
fn an_added_policy_is_read_back_and_guards_a_collection() {
    workers::block_on(async {
        let (db, _) = local_db();
        let context = super::policy_store::signed_by(1);
        let id = db.add_dac_policy_as(&context, POLICY).await.unwrap();

        let stored = db.get_dac_policy_as(&context, &id).await.unwrap().unwrap();
        assert_eq!(stored.name, "Sensitive Rows");
        let listed = db.list_dac_policies_as(&context).await.unwrap();
        assert!(listed.iter().any(|policy| policy.id == id));
        assert!(db
            .get_dac_policy_as(&context, "missing")
            .await
            .unwrap()
            .is_none());

        db.validate_resource_interface(&id, "users").await.unwrap();
        let err = db
            .validate_resource_interface(&id, "orders")
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("resource does not exist on the specified policy"),
            "{err}"
        );
    })
    .unwrap()
}

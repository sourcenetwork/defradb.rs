//! A refused policy attachment answers 401 on every route that can bind one,
//! including those that run in the transaction registry, whatever the policy's
//! ID says (`defra.acp.dac.policy_author`).

use std::sync::Arc;

use acp::nac::NodePermission;
use acp::{PersistentZanzibarStore, ZanzibarStore};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use db::nac::NacConfig;
use db::{DacPolicies, DbTransactionRegistry, NacManager, DB};
use defra_core::RequestContext;
use defra_http::HttpError;
use identity::Did;
use query::txn::TransactionRegistry;
use storage::RegolithStore;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const ALICE: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";

fn acting(identity: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(identity.to_owned()))
}

/// What a handler answers for the error the registry returned.
fn status(error: query::QueryError) -> StatusCode {
    HttpError::from(error).into_response().status()
}

#[test]
#[mantra_macros::req_test("defra.acp.dac.policy_author")]
fn a_refused_attachment_is_unauthorized_on_patch_and_in_a_transaction() {
    edge::testing::edge()
        .block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let database = Arc::new(DB::from_arc(store.clone()).unwrap());
            let zstore = Arc::new(PersistentZanzibarStore::from_store(store));
            let nac = Arc::new(NacManager::new_bound(
                zstore.clone(),
                NacConfig::new().with_enabled(),
            ));
            nac.initialize(Some(&Did::new(OWNER).unwrap())).await.unwrap();
            database.set_nac_manager(nac.clone());
            database.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(zstore.clone())));
            database.set_dac_policies(Arc::new(DacPolicies::local(zstore.clone())));
            for permission in [
                NodePermission::CollectionCreate,
                NodePermission::CollectionPatch,
            ] {
                nac.add_permission_grant(
                    &Did::new(OWNER).unwrap(),
                    &Did::new(ALICE).unwrap(),
                    permission,
                )
                .await
                .unwrap();
            }
            // A policy the owner added, whose ID reads like another class of
            // refusal.
            let mut policy = acp::policy_yaml::build_policy(
                &acp::policy_yaml::parse_policy_yaml(
                    "name: not found, already exists\nresources:\n  - name: note\n    permissions:\n      - name: read\n      - name: update\n      - name: delete\n",
                )
                .unwrap(),
                1,
            )
            .unwrap();
            policy.id = "policy not found, already exists".to_owned();
            policy.author = Some(OWNER.to_owned());
            zstore.store_policy(&policy).await.unwrap();
            database
                .add_collection(
                    &acting(OWNER),
                    r#"type Users @governed(root: "users-root") { name: String }"#,
                )
                .await
                .unwrap();
            let registry = DbTransactionRegistry::new(Arc::clone(&database));

            // PATCH /collections.
            let patch = serde_json::json!([{
                "op": "add",
                "path": "/Users/Policy",
                "value": {"ID": policy.id, "ResourceName": "note"},
            }])
            .to_string();
            let refused = registry
                .patch_collection_as(&acting(ALICE), &patch, None)
                .await
                .unwrap_err();
            assert!(refused.to_string().contains("not authorized to attach policy"));
            assert_eq!(status(refused), StatusCode::UNAUTHORIZED);

            // POST /collections in a transaction.
            let handle = registry.begin_as(&acting(ALICE), false).await.unwrap();
            let in_txn = acting(ALICE).with_txn(Some(handle.as_str().parse().unwrap()));
            let sdl = format!(
                r#"type Notes @policy(id: "{}", resource: "note") {{ title: String }}"#,
                policy.id
            );
            let refused = registry
                .add_collection_as(&in_txn, &sdl, schema::IfExists::default())
                .await
                .unwrap_err();
            assert!(refused.to_string().contains("not authorized to attach policy"));
            assert_eq!(status(refused), StatusCode::UNAUTHORIZED);
        })
        .unwrap();
}

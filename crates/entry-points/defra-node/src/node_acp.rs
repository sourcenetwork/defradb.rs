use crate::Error;
use crate::Result;
use std::sync::Arc;

pub(crate) struct DocumentAcpSetup {
    pub document_acp: Arc<dyn acp::DocumentACP>,
    pub local_zanzibar_store: Option<Arc<dyn acp::ZanzibarStore>>,
    /// The node's DAC policies, installed on the database.
    pub dac_policies: Arc<db::DacPolicies>,
}

pub(crate) fn create_document_acp(store: Arc<storage::RegolithStore>) -> DocumentAcpSetup {
    // Memory and disk profiles both share the engine with document rows.
    let zanzibar_store = Arc::new(acp::PersistentZanzibarStore::from_store(store));
    let document_acp = Arc::new(acp::ZanzibarDocumentACP::new(zanzibar_store.clone()));
    local_document_acp_setup(document_acp, zanzibar_store)
}

/// The node's NAC manager. With `owner`, NAC is enabled at startup and owned
/// by it; without, NAC stays off until enabled at runtime. A status change
/// that loses its commit re-runs up to `max_txn_retries` times, as the
/// database's transactions do. Only a node in `development` mode purges it.
pub(crate) async fn create_nac_manager<S>(
    store: Arc<S>,
    owner: Option<&identity::Did>,
    max_txn_retries: u32,
    development: bool,
) -> Result<Arc<dyn db::NacManagerApi>>
where
    S: storage::corekv::Store + 'static,
{
    let nac_store = Arc::new(acp::PersistentZanzibarStore::from_store(store));
    let mut nac_config = db::NacConfig::new().with_max_txn_retries(max_txn_retries);
    nac_config.dev_mode = development;
    if owner.is_some() {
        nac_config = nac_config.with_enabled();
    }
    let manager = Arc::new(db::NacManager::new_bound(nac_store, nac_config));
    manager.initialize(owner).await.map_err(Error::NacInit)?;
    Ok(manager)
}

fn local_document_acp_setup(
    document_acp: Arc<dyn acp::DocumentACP>,
    zanzibar_store: Arc<dyn acp::ZanzibarStore>,
) -> DocumentAcpSetup {
    DocumentAcpSetup {
        document_acp,
        dac_policies: Arc::new(db::DacPolicies::local(zanzibar_store.clone())),
        local_zanzibar_store: Some(zanzibar_store),
    }
}

#[cfg(test)]
mod tests {
    use super::create_document_acp;
    use acp::{DocumentPermission, Identity, StorePolicyOptions};
    use identity::Did;
    use std::sync::Arc;

    fn did(value: &str) -> Did {
        Did::new(value).unwrap()
    }

    #[test]
    fn local_document_acp_enforces_stored_custom_policy() {
        workers::block_on(async {
            let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
            let acp_setup = create_document_acp(store);

            let document_acp = acp_setup.document_acp;
            let local_store = acp_setup
                .local_zanzibar_store
                .expect("local ACP should expose a Zanzibar store");

            let parsed = acp::policy_text::checked(
                r#"
name: Viewer Policy
resources:
  - name: users
    relations:
      - name: viewer
        types: [actor]
      - name: editor
        types: [actor]
      - name: remover
        types: [actor]
    permissions:
      - name: read
        expr: viewer
      - name: share
        expr: viewer
      - name: decrypt
        expr: viewer
      - name: update
        expr: editor
      - name: delete
"#,
            )
            .unwrap();
            let policy = acp::policy_yaml::build_policy(&parsed, 1).unwrap();
            let options = StorePolicyOptions::new()
                .with_validation()
                .with_dpi_enforcement();
            local_store
                .store_policy_with_options(&policy, &options)
                .await
                .unwrap();

            let owner = did("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK");
            let viewer = did("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR");

            document_acp
                .register_doc_object(&owner, &policy.id, "users", "doc1", &[])
                .await
                .unwrap();
            document_acp
                .add_actor_relationship(&owner, &viewer, &policy.id, "users", "doc1", "viewer", &[])
                .await
                .unwrap();

            assert!(document_acp
                .check_doc_access(
                    &Identity::Authenticated(viewer.clone()),
                    DocumentPermission::Read,
                    &policy.id,
                    "users",
                    "doc1",
                )
                .await
                .unwrap());
            assert!(!document_acp
                .check_doc_access(
                    &Identity::Authenticated(viewer),
                    DocumentPermission::Update,
                    &policy.id,
                    "users",
                    "doc1",
                )
                .await
                .unwrap());
        })
        .unwrap()
    }
}

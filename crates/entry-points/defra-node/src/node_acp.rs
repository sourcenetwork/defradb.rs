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

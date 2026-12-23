//! NacManagerApi trait implementation for NacManager.

use acp::nac::{NacStatus, NodeDecision, NodePermission};
use async_trait::async_trait;
use identity::Did;

use crate::nac::error::Result;

use super::{
    NacCaller, NacCollectionLookup, NacCollectionRelationshipRequest, NacInfo, NacManager,
    NacManagerApi, NacRelationshipRequest,
};

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl NacManagerApi for NacManager {
    fn watch(&self) -> Option<super::NacWatch> {
        NacManager::watch(self)
    }
    async fn initialize(&self, owner_identity: Option<&Did>) -> crate::Result<()> {
        Ok(NacManager::initialize(self, owner_identity).await?)
    }
    async fn status(&self) -> NacStatus {
        NacManager::status(self).await
    }
    async fn owner(&self) -> Option<Did> {
        NacManager::owner(self).await
    }
    async fn is_enabled(&self) -> bool {
        NacManager::is_enabled(self).await
    }
    async fn check_permission(
        &self,
        identity: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool> {
        Ok(NacManager::check_permission(self, identity, permission).await?)
    }
    async fn decide(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        NacManager::decide(self, identity, permissions).await
    }
    async fn decide_while_enabled(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<Option<NodeDecision>> {
        NacManager::decide_while_enabled(self, identity, permissions).await
    }
    async fn decide_collection(
        &self,
        collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        NacManager::decide_collection(self, collection_id, identity, permissions).await
    }
    async fn decide_collection_while_enabled(
        &self,
        collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<Option<NodeDecision>> {
        NacManager::decide_collection_while_enabled(self, collection_id, identity, permissions)
            .await
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn decide_collection_in_txn(
        &self,
        view: datastore::NamespaceView,
        collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        if !NacManagerApi::binds_transactions(self) {
            return NacManager::decide_collection(self, collection_id, identity, permissions).await;
        }
        let scoped = self.nac.scoped(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        scoped
            .load()
            .await
            .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        Ok(NodeDecision::from_outcomes(
            permissions,
            scoped
                .check_collection_in_order(collection_id, identity, permissions)
                .await,
        )
        .map_err(|error| super::error::Error::Acp(error.to_string()))?)
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn decide_collection_bound_in_txn(
        &self,
        view: datastore::NamespaceView,
        collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
        require_active: bool,
    ) -> crate::Result<Option<NodeDecision>> {
        if !NacManagerApi::binds_transactions(self) {
            return Ok(None);
        }
        let scoped = self.nac.scoped(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        scoped
            .load()
            .await
            .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        if require_active && scoped.status().await != NacStatus::Enabled {
            return Ok(None);
        }
        Ok(NodeDecision::from_outcomes(
            permissions,
            scoped
                .check_collection_in_order(collection_id, identity, permissions)
                .await,
        )
        .map(Some)
        .map_err(|error| super::error::Error::Acp(error.to_string()))?)
    }
    async fn check_permissions_in_memory(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> Option<Vec<Result<bool>>> {
        let grants = self.edge_snapshot()?;
        Some(grants.check_all(identity, permissions).await)
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn decide_in_txn(
        &self,
        view: datastore::NamespaceView,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        if !NacManagerApi::binds_transactions(self) {
            return NacManager::decide(self, identity, permissions).await;
        }
        let scoped = self.nac.scoped(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        scoped
            .load()
            .await
            .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        Ok(NodeDecision::from_outcomes(
            permissions,
            scoped.check_in_order(identity, permissions).await,
        )
        .map_err(|error| super::error::Error::Acp(error.to_string()))?)
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn decide_bound_in_txn(
        &self,
        view: datastore::NamespaceView,
        identity: &Did,
        permissions: &[NodePermission],
        require_active: bool,
    ) -> crate::Result<Option<NodeDecision>> {
        if !NacManagerApi::binds_transactions(self) {
            return Ok(None);
        }
        let scoped = self.nac.scoped(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        scoped
            .load()
            .await
            .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        if require_active && scoped.status().await != NacStatus::Enabled {
            return Ok(None);
        }
        Ok(NodeDecision::from_outcomes(
            permissions,
            scoped.check_in_order(identity, permissions).await,
        )
        .map(Some)
        .map_err(|error| super::error::Error::Acp(error.to_string()))?)
    }
    fn binds_transactions(&self) -> bool {
        self.transaction_store_bound && self.nac.supports_transactions()
    }
    fn edge_refresh_owed(&self) -> storage::corekv::OnCommit {
        self.refresh_edge_on_commit()
    }
    async fn check_any_permission(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<bool> {
        Ok(NacManager::check_any_permission(self, identity, permissions).await?)
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn decide_any_in_txn(
        &self,
        view: datastore::NamespaceView,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<Option<bool>> {
        if !self.transaction_store_bound || !self.nac.supports_transactions() {
            return Ok(None);
        }
        let scoped = self.scoped(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        scoped
            .nac
            .load()
            .await
            .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        Ok(Some(
            scoped
                .nac
                .check_any(identity, permissions)
                .await
                .map_err(|error| super::error::Error::Acp(error.to_string()))?,
        ))
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn record_collection_owners_in_txn(
        &self,
        view: datastore::NamespaceView,
        object_ids: &[String],
        owner: &Did,
    ) -> crate::Result<Option<bool>> {
        if !self.transaction_store_bound || !self.nac.supports_transactions() {
            return Ok(None);
        }
        let scoped = self.scoped(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        // One policy load for the whole batch.
        scoped
            .nac
            .load()
            .await
            .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        if scoped.nac.status().await != NacStatus::Enabled {
            return Ok(Some(false));
        }
        for object_id in object_ids {
            scoped
                .nac
                .record_collection_owner(object_id, owner)
                .await
                .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        }
        Ok(Some(true))
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn clear_collection_relations_in_txn(
        &self,
        view: datastore::NamespaceView,
        object_ids: &[String],
    ) -> crate::Result<Option<()>> {
        if !self.transaction_store_bound || !self.nac.supports_transactions() {
            return Ok(None);
        }
        let scoped = self.scoped(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        for object_id in object_ids {
            scoped
                .nac
                .clear_collection_relations(object_id)
                .await
                .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        }
        Ok(Some(()))
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn change_source_permission_in_txn(
        &self,
        view: datastore::NamespaceView,
        requestor: &Did,
        change: &super::SourcePermissionChange<'_>,
    ) -> crate::Result<Option<bool>> {
        if !self.transaction_store_bound || !self.nac.supports_transactions() {
            return Ok(None);
        }
        let scoped = self.nac.scoped_transaction(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        scoped
            .load()
            .await
            .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        Ok(scoped
            .change_source_permission(
                requestor,
                change.permission,
                change.parent_source,
                change.subject_kind,
                change.subject,
                change.delete,
            )
            .await
            .map(Some)
            .map_err(|error| match error {
                acp::error::Error::NotOwner { .. } | acp::error::Error::PermissionDenied(_) => {
                    super::error::Error::PermissionDenied
                }
                other => super::error::Error::Acp(other.to_string()),
            })?)
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn source_permission_matches_in_txn(
        &self,
        view: datastore::NamespaceView,
        change: &super::SourcePermissionChange<'_>,
    ) -> crate::Result<Option<bool>> {
        if !self.transaction_store_bound || !self.nac.supports_transactions() {
            return Ok(None);
        }
        let scoped = self.nac.scoped_transaction(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        Ok(scoped
            .source_permission_matches(
                change.permission,
                change.parent_source,
                change.subject_kind,
                change.subject,
                change.delete,
            )
            .await
            .map(Some)
            .map_err(|error| super::error::Error::Acp(error.to_string()))?)
    }
    async fn is_admin(&self, identity: &Did) -> crate::Result<bool> {
        Ok(NacManager::is_admin(self, identity).await?)
    }
    async fn is_admin_persisted(&self, identity: &Did) -> crate::Result<bool> {
        Ok(NacManager::is_admin_persisted(self, identity).await?)
    }
    async fn is_owner(&self, identity: &Did) -> bool {
        NacManager::is_owner(self, identity).await
    }
    async fn enable(&self, owner: &Did) -> crate::Result<()> {
        Ok(NacManager::enable(self, owner).await?)
    }
    async fn disable_as(&self, caller: &NacCaller) -> crate::Result<()> {
        Ok(NacManager::disable_as(self, caller).await?)
    }
    async fn re_enable_as(&self, caller: &NacCaller) -> crate::Result<()> {
        Ok(NacManager::re_enable_as(self, caller).await?)
    }
    async fn change_relationship_as(
        &self,
        caller: &NacCaller,
        request: &NacRelationshipRequest,
    ) -> crate::Result<bool> {
        Ok(NacManager::change_relationship_as(self, caller, request).await?)
    }
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    async fn change_collection_relationship_in_txn(
        &self,
        view: datastore::NamespaceView,
        caller: &NacCaller,
        request: &NacCollectionRelationshipRequest,
        collection_lookup: NacCollectionLookup,
    ) -> crate::Result<Option<(bool, String)>> {
        if !self.transaction_store_bound || !self.nac.supports_transactions() {
            return Ok(None);
        }
        let scoped = self.scoped(std::sync::Arc::new(
            acp::zanzibar::store::TransactionZanzibarStore::new(view),
        ));
        scoped
            .nac
            .load()
            .await
            .map_err(|error| super::error::Error::Acp(error.to_string()))?;
        scoped
            .decide_collection_relationship(caller, request, collection_lookup)
            .await
            .map(Some)
    }
    async fn purge(&self, requestor: &Did) -> crate::Result<()> {
        Ok(NacManager::purge(self, requestor).await?)
    }
    async fn add_admin(&self, requestor: &Did, target: &Did) -> crate::Result<bool> {
        Ok(NacManager::add_admin(self, requestor, target).await?)
    }
    async fn remove_admin(&self, requestor: &Did, target: &Did) -> crate::Result<bool> {
        Ok(NacManager::remove_admin(self, requestor, target).await?)
    }
    async fn add_permission_grant(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool> {
        Ok(NacManager::add_permission_grant(self, requestor, target, permission).await?)
    }
    async fn remove_permission_grant(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool> {
        Ok(NacManager::remove_permission_grant(self, requestor, target, permission).await?)
    }
    async fn info(&self) -> NacInfo {
        NacManager::info(self).await
    }
    async fn explain_subject(
        &self,
        caller: &NacCaller,
        requestor: &Did,
        subject: &Did,
    ) -> crate::Result<Vec<acp::nac::PermissionProvenance>> {
        Ok(NacManager::explain_subject(self, caller, requestor, subject).await?)
    }
}

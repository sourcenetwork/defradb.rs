//! Node Access Control state, factory and trait wiring.

mod edge;
mod news;
pub(crate) use edge::EdgeRefreshOwed;
pub mod error;
pub mod factory;
mod toggle;
mod trait_impl;
mod watch;
mod write;

pub use error::{Error, Result};
pub use factory::create_memory_nac_manager;
#[cfg(not(target_arch = "wasm32"))]
pub use factory::create_persistent_nac_manager;
pub use toggle::NacCaller;
pub use watch::{NacListener, NacWatch};
pub use write::{
    NacChange, NacCollectionLookup, NacCollectionRelation, NacCollectionRelationshipRequest,
    NacRelation, NacRelationshipRequest, NacTarget,
};

use std::sync::Arc;

use acp::nac::{NacStatus, NodeACP, NodeDecision, NodePermission};
use acp::ZanzibarStore;
use async_trait::async_trait;
use identity::Did;

/// NAC configuration options.
#[derive(Debug, Clone, Default)]
pub struct NacConfig {
    /// Whether NAC should be enabled.
    pub enabled: bool,

    /// Whether dev mode is enabled (allows purge operation).
    pub dev_mode: bool,

    /// Path to store NAC data (if using persistent storage).
    pub data_path: Option<String>,

    /// Re-runs of a status change after a lost commit; `None` keeps the
    /// engine default.
    pub max_txn_retries: Option<u32>,
}

impl NacConfig {
    /// Create a new NAC config.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable NAC.
    pub fn with_enabled(mut self) -> Self {
        self.enabled = true;
        self
    }

    /// Enable dev mode (allows purge).
    pub fn with_dev_mode(mut self) -> Self {
        self.dev_mode = true;
        self
    }

    /// Set the data path for persistent storage.
    pub fn with_data_path(mut self, path: impl Into<String>) -> Self {
        self.data_path = Some(path.into());
        self
    }

    /// Re-run a status change up to `retries` times after a lost commit.
    pub fn with_max_txn_retries(mut self, retries: u32) -> Self {
        self.max_txn_retries = Some(retries);
        self
    }

    /// Runs a status change gets in all, the first included.
    #[cfg(not(target_arch = "wasm32"))]
    fn attempts(&self) -> u32 {
        storage::corekv::engine_retry_options(
            self.max_txn_retries
                .unwrap_or(storage::corekv::DEFAULT_MAX_TXN_RETRIES),
        )
        .max_attempts
    }
}

/// One source-scoped native permission relationship change.
pub struct SourcePermissionChange<'a> {
    pub permission: NodePermission,
    pub parent_source: Option<&'a str>,
    pub subject_kind: &'a str,
    pub subject: &'a str,
    pub delete: bool,
}

/// Trait for NAC manager operations, enabling dynamic dispatch over different store backends.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait NacManagerApi: defra_core::thread_bounds::MaybeSendSync {
    /// News of committed changes to node access control; `None` when this
    /// provider cannot watch.
    fn watch(&self) -> Option<NacWatch> {
        None
    }
    async fn initialize(&self, owner_identity: Option<&Did>) -> crate::Result<()>;
    async fn status(&self) -> NacStatus;
    async fn owner(&self) -> Option<Did>;
    async fn is_enabled(&self) -> bool;
    async fn check_permission(
        &self,
        identity: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool>;
    /// [`Self::check_permission`] for each of `permissions` in order, up to
    /// the first that is not granted: the first refused, or the error of the
    /// first whose check fails. A provider may decide them all in one
    /// evaluation.
    async fn decide(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        for &permission in permissions {
            if !self.check_permission(identity, permission).await? {
                return Ok(NodeDecision::Refused(permission));
            }
        }
        Ok(NodeDecision::Granted)
    }
    /// [`Self::decide`] while NAC is enabled, `None` while it is off or was
    /// never set up, both answered from one read of its state: turning NAC off
    /// during the call never reads as a grant.
    async fn decide_while_enabled(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<Option<NodeDecision>>;
    /// [`Self::check_permission`] for each of `permissions` in order, up to
    /// and including the first that is not granted, answered from memory
    /// without reading storage: `None` when this provider cannot. A caller
    /// off the database's workers can take this answer in place.
    async fn check_permissions_in_memory(
        &self,
        _identity: &Did,
        _permissions: &[NodePermission],
    ) -> Option<Vec<Result<bool>>> {
        None
    }
    /// A database transaction wrote a NAC tuple without this manager (a
    /// document projector, or a source grant, writes it straight into the
    /// ACP store): the commit work that rebuilds the edge snapshot.
    fn edge_refresh_owed(&self) -> storage::corekv::OnCommit {
        storage::corekv::OnCommit::Async(storage::corekv::make_async_callback(|| async {}))
    }
    /// [`Self::decide`] evaluated against `collection:<collection_id>`, in one
    /// evaluation (node arm first, then the collection's own relations).
    async fn decide_collection(
        &self,
        _collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        self.decide(identity, permissions).await
    }
    /// [`Self::decide_collection`] while NAC is enabled, `None` while it is
    /// off or was never set up, as [`Self::decide_while_enabled`].
    async fn decide_collection_while_enabled(
        &self,
        _collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<Option<NodeDecision>> {
        self.decide_while_enabled(identity, permissions).await
    }
    /// [`Self::decide_collection`] through the given transaction, in one
    /// evaluation: the default provider cannot bind it and answers from its
    /// own store.
    async fn decide_collection_in_txn(
        &self,
        _view: datastore::NamespaceView,
        collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        self.decide_collection(collection_id, identity, permissions)
            .await
    }
    /// Decide collection-scoped `permissions` in order through the given
    /// transaction, in one evaluation. `None` means the provider cannot bind,
    /// or NAC is inactive when `require_active` is set.
    async fn decide_collection_bound_in_txn(
        &self,
        _view: datastore::NamespaceView,
        _collection_id: &str,
        _identity: &Did,
        _permissions: &[NodePermission],
        _require_active: bool,
    ) -> crate::Result<Option<NodeDecision>> {
        Ok(None)
    }
    /// [`Self::decide`] through the given transaction, in one evaluation: the
    /// default provider cannot bind it and answers from its own store.
    async fn decide_in_txn(
        &self,
        _view: datastore::NamespaceView,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        self.decide(identity, permissions).await
    }
    /// Whether `identity` holds any one of `permissions`, in one evaluation
    /// with one result cache and a fresh work budget per permission. NAC that
    /// is not enabled grants them all, so an empty list is allowed too.
    async fn check_any_permission(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<bool> {
        if permissions.is_empty() {
            return Ok(true);
        }
        for &permission in permissions {
            if self.check_permission(identity, permission).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// [`Self::check_any_permission`] read in the transaction `view` belongs
    /// to, in one evaluation: `None` when the provider cannot bind.
    async fn decide_any_in_txn(
        &self,
        _view: datastore::NamespaceView,
        _identity: &Did,
        _permissions: &[NodePermission],
    ) -> crate::Result<Option<bool>> {
        Ok(None)
    }
    /// Write each of `object_ids`' `owner` relationship in the transaction
    /// `view` belongs to, when NAC is enabled there: `Some(false)` when it is
    /// not. `None` when the provider cannot bind, which a caller that writes a
    /// collection with NAC enabled records as a failure rather than
    /// committing outside the transaction.
    async fn record_collection_owners_in_txn(
        &self,
        _view: datastore::NamespaceView,
        _object_ids: &[String],
        _owner: &Did,
    ) -> crate::Result<Option<bool>> {
        Ok(None)
    }
    /// Remove every relationship on each of `object_ids` in the transaction
    /// `view` belongs to, whether or not NAC is enabled; `None` when the
    /// provider cannot bind, so it holds no collection relation to clear.
    async fn clear_collection_relations_in_txn(
        &self,
        _view: datastore::NamespaceView,
        _object_ids: &[String],
    ) -> crate::Result<Option<()>> {
        Ok(None)
    }
    /// Decide `permissions` in order through the given transaction, in one
    /// evaluation. None means the provider cannot bind, or NAC is inactive
    /// when active NAC is required. The view must share this manager's store;
    /// this method does not verify identity.
    async fn decide_bound_in_txn(
        &self,
        _view: datastore::NamespaceView,
        _identity: &Did,
        _permissions: &[NodePermission],
        _require_active: bool,
    ) -> crate::Result<Option<NodeDecision>> {
        Ok(None)
    }
    /// Whether [`Self::decide_bound_in_txn`] reads the transaction it is
    /// given: false for a provider that cannot bind one.
    fn binds_transactions(&self) -> bool {
        false
    }
    /// Change a source relationship only through the caller's bound store.
    async fn change_source_permission_in_txn(
        &self,
        _view: datastore::NamespaceView,
        _requestor: &Did,
        _change: &SourcePermissionChange<'_>,
    ) -> crate::Result<Option<bool>> {
        Ok(None)
    }
    /// Observe whether a source edge already matches, on the bound transaction.
    async fn source_permission_matches_in_txn(
        &self,
        _view: datastore::NamespaceView,
        _change: &SourcePermissionChange<'_>,
    ) -> crate::Result<Option<bool>> {
        Ok(None)
    }
    async fn is_admin(&self, identity: &Did) -> crate::Result<bool>;
    async fn is_admin_persisted(&self, identity: &Did) -> crate::Result<bool>;
    async fn is_owner(&self, identity: &Did) -> bool;
    async fn enable(&self, owner: &Did) -> crate::Result<()>;
    /// Turn NAC off for `caller`, deciding in the write that changes it.
    async fn disable_as(&self, caller: &NacCaller) -> crate::Result<()>;
    /// Turn NAC back on for `caller`, deciding in the write that changes it.
    async fn re_enable_as(&self, caller: &NacCaller) -> crate::Result<()>;
    /// Add or remove a relationship for `caller`, deciding in the write that
    /// makes the change; whether the relationship was there before.
    async fn change_relationship_as(
        &self,
        caller: &NacCaller,
        request: &NacRelationshipRequest,
    ) -> crate::Result<bool>;
    /// Add or remove a collection relationship (`reader`) for `caller` inside
    /// the transaction `view` belongs to, deciding in the same transaction as
    /// the write; returns `(existed_or_found, object_id)` so the caller can
    /// audit only after commit. Returns `None` when the provider cannot bind
    /// the caller's transaction.
    async fn change_collection_relationship_in_txn(
        &self,
        _view: datastore::NamespaceView,
        _caller: &NacCaller,
        _request: &NacCollectionRelationshipRequest,
        _collection_lookup: NacCollectionLookup,
    ) -> crate::Result<Option<(bool, String)>> {
        Ok(None)
    }
    async fn purge(&self, requestor: &Did) -> crate::Result<()>;
    async fn add_admin(&self, requestor: &Did, target: &Did) -> crate::Result<bool>;
    async fn remove_admin(&self, requestor: &Did, target: &Did) -> crate::Result<bool>;
    async fn add_permission_grant(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool>;
    async fn remove_permission_grant(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool>;
    async fn info(&self) -> NacInfo;
    /// Every way `subject` holds each node permission, for a requester who
    /// is `subject`, an admin, or holds `NacStatus`. A refusal is
    /// [`Error::PermissionDenied`].
    async fn explain_subject(
        &self,
        _caller: &NacCaller,
        _requestor: &Did,
        _subject: &Did,
    ) -> crate::Result<Vec<acp::nac::PermissionProvenance>> {
        Err(
            Error::Other("node permission explanations are unsupported by this provider".into())
                .into(),
        )
    }
}

/// The engine's outcomes for permissions checked in order, as a failed
/// permission check reports them.
fn checked(outcomes: Vec<acp::Result<bool>>) -> Vec<Result<bool>> {
    outcomes
        .into_iter()
        .map(|outcome| {
            outcome
                .map_err(|error| Error::Acp(format!("permission check failed: {}", error)).into())
        })
        .collect()
}

/// NAC manager that provides config-aware NAC operations.
///
/// The manager wraps the `NodeACP` and provides:
/// - Initialization based on configuration
/// - Permission checking with config-aware fallbacks
/// - Admin management with authorization
pub struct NacManager {
    nac: Arc<NodeACP>,
    config: NacConfig,
    transaction_store_bound: bool,
    /// The committed grants edge checks read; see [`edge`].
    edge: Arc<edge::EdgeGrants>,
    /// News of committed changes to node access control. Scoped managers and
    /// write attempts share none: only the outer manager tells.
    watch: Option<NacWatch>,
}

impl NacManager {
    /// Create a new NAC manager with the given store and config.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn new(store: Arc<dyn ZanzibarStore>, config: NacConfig) -> Self {
        Self {
            nac: Arc::new(NodeACP::new(store)),
            config,
            transaction_store_bound: false,
            edge: Arc::new(edge::EdgeGrants::new()),
            watch: Some(NacWatch::new()),
        }
    }

    /// The caller supplies the same storage engine used by its database transactions.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn new_bound(store: Arc<dyn ZanzibarStore>, config: NacConfig) -> Self {
        Self {
            nac: Arc::new(NodeACP::new(store)),
            config,
            transaction_store_bound: true,
            edge: Arc::new(edge::EdgeGrants::new()),
            watch: Some(NacWatch::new()),
        }
    }

    /// A manager over `store` (a transaction or a scope) that shares this
    /// one's policy snapshot. It has no edge snapshot of its own: its checks
    /// read `store`.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn scoped(&self, store: Arc<dyn ZanzibarStore>) -> NacManager {
        NacManager {
            nac: Arc::new(self.nac.scoped(store)),
            config: self.config.clone(),
            transaction_store_bound: self.transaction_store_bound,
            edge: Arc::new(edge::EdgeGrants::new()),
            watch: None,
        }
    }

    /// News of committed changes to node access control, when this manager
    /// is the outer one.
    pub fn watch(&self) -> Option<NacWatch> {
        self.watch.clone()
    }

    /// The news of one write to node access control, to tell once.
    fn news(&self) -> news::News {
        news::News::new(Arc::clone(&self.edge), self.watch.clone())
    }

    /// Tells listeners about a change this manager committed itself.
    pub(super) fn tell(&self, went_off: bool) {
        self.news().tell(went_off);
    }

    /// Initialize NAC from config and possibly enable it.
    ///
    /// This should be called during node startup. If NAC is configured to be
    /// enabled and an owner identity is provided, NAC will be activated. The
    /// owner is set only the first time: a store whose NAC was set up before
    /// keeps its owner, and a start naming another one logs a warning.
    pub async fn initialize(&self, owner_identity: Option<&Did>) -> crate::Result<()> {
        // Every write goes through the retrying write path: a commit conflict
        // on the policy body runs the whole start again instead of failing it.
        // The attempt loads the state it decides on, in the same transaction
        // that rewrites the body, so it never reads a body it does not write
        // with.
        let owner = owner_identity.cloned();
        let configured = self
            .in_write_and(
                move |manager| {
                    let owner = owner.clone();
                    async move {
                        manager.upgrade_stored_policy().await?;
                        manager.initialize_loaded(owner.as_ref()).await
                    }
                },
                |enabled| enabled.then_some(false),
            )
            .await?;
        if configured.is_some() {
            return Ok(());
        }

        // A store with no scopes of its own: the same steps through it.
        self.nac
            .load()
            .await
            .map_err(|e| Error::Other(format!("failed to load NAC state: {}", e)))?;
        self.upgrade_stored_policy().await?;
        if self.initialize_loaded(owner_identity).await? {
            self.tell(false);
        }
        Ok(())
    }

    /// Rewrite a stored NAC policy from an older build in place, its
    /// relationships untouched. Nothing to do when the store holds no policy
    /// (NAC was never configured) or an already-current one.
    async fn upgrade_stored_policy(&self) -> crate::Result<()> {
        self.nac
            .upgrade_policy()
            .await
            .map_err(|e| Error::Other(format!("failed to upgrade NAC state: {}", e)))?;
        Ok(())
    }

    /// [`Self::initialize`] once the state is loaded and any old policy body
    /// is rewritten: enable NAC the first time it is asked for, and warn when
    /// a start names another owner.
    async fn initialize_loaded(&self, owner_identity: Option<&Did>) -> crate::Result<bool> {
        let mut enabled = false;
        if self.config.enabled {
            let current_status = self.nac.status().await;

            match current_status {
                NacStatus::NotConfigured => {
                    if let Some(owner) = owner_identity {
                        self.nac
                            .enable(owner)
                            .await
                            .map_err(|e| Error::Other(format!("failed to enable NAC: {}", e)))?;
                        enabled = true;
                        tracing::info!(
                            target: "nac::startup",
                            owner = %owner,
                            "NAC enabled for the first time"
                        );
                    } else {
                        return Err(
                            Error::Other("can not start nac without identity".into()).into()
                        );
                    }
                }
                NacStatus::Enabled => {
                    tracing::info!(
                        target: "nac::startup",
                        "NAC already enabled from previous session"
                    );
                    self.warn_on_another_owner(owner_identity).await;
                }
                // Go starts a disabled NAC disabled: only re-enable turns it
                // back on.
                NacStatus::DisabledTemporarily => {
                    tracing::info!(
                        target: "nac::startup",
                        "NAC starts temporarily disabled; re-enable it to turn it back on"
                    );
                    self.warn_on_another_owner(owner_identity).await;
                }
                _ => return Err(Error::Other("unexpected NacStatus variant".to_string()).into()),
            }
        }

        Ok(enabled)
    }

    /// Logs a warning when a start names an owner other than the one NAC
    /// was first set up with, which it keeps.
    async fn warn_on_another_owner(&self, given: Option<&Did>) {
        let Some(given) = given else {
            return;
        };
        let owner = self.nac.owner().await;
        if owner.as_ref() != Some(given) {
            tracing::warn!(
                target: "nac::startup",
                given = %given,
                owner = ?owner,
                "node ACP keeps the owner it was first set up with; the owner given at startup is ignored"
            );
        }
    }

    /// Get the current NAC status.
    pub async fn status(&self) -> NacStatus {
        self.nac.status().await
    }

    /// Get the owner identity.
    pub async fn owner(&self) -> Option<Did> {
        self.nac.owner().await
    }

    /// Check if NAC is effectively enabled.
    pub async fn is_enabled(&self) -> bool {
        self.nac.status().await == NacStatus::Enabled
    }

    /// Check if an identity has a specific node permission.
    pub async fn check_permission(
        &self,
        identity: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool> {
        if let Some(grants) = self.edge.current() {
            return grants.check(identity, permission).await;
        }
        if let Some(scope) = self
            .nac
            .begin_scope(true)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?
        {
            let scoped = self.scoped(scope.store());
            scoped
                .nac
                .load()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            let scoped: Box<dyn NacManagerApi> = Box::new(scoped);
            let result = scoped.check_permission(identity, permission).await?;
            drop(scoped);
            scope
                .commit()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            return Ok(result);
        }

        Ok(self
            .nac
            .check_permission(identity, permission)
            .await
            .map_err(|e| Error::Acp(format!("permission check failed: {}", e)))?)
    }

    /// [`Self::check_permission`] for each of `permissions` in order, read in
    /// one scope and decided in one evaluation: the first refused, or the
    /// error of the first whose check fails.
    pub async fn decide(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        Ok(self
            .decide_while_enabled(identity, permissions)
            .await?
            .unwrap_or(NodeDecision::Granted))
    }

    /// [`Self::decide`] while NAC is enabled, `None` while it is not: the
    /// status and the decision come from one snapshot, or one scope.
    pub async fn decide_while_enabled(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<Option<NodeDecision>> {
        let decide = |outcomes: Option<Vec<Result<bool>>>| {
            outcomes
                .map(|outcomes| NodeDecision::from_outcomes(permissions, outcomes))
                .transpose()
        };
        if let Some(grants) = self.edge.current() {
            return decide(grants.check_all_while_enabled(identity, permissions).await);
        }
        let scope = self
            .nac
            .begin_scope(true)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        let Some(scope) = scope else {
            return decide(
                self.nac
                    .check_in_order_while_enabled(identity, permissions)
                    .await
                    .map(checked),
            );
        };
        let scoped = self.scoped(scope.store());
        scoped
            .nac
            .load()
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        let decided = decide(
            scoped
                .nac
                .check_in_order_while_enabled(identity, permissions)
                .await
                .map(checked),
        );
        drop(scoped);
        // A scope that fails to commit fails the decision, as it does when
        // each permission is read in a scope of its own.
        scope
            .commit()
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        decided
    }

    /// [`Self::decide`] evaluated against `collection:<collection_id>`: one
    /// evaluation, node arm first. When the edge's node snapshot already
    /// grants every requested permission on the node arm, returns `Granted`
    /// without reading storage; otherwise evaluates `collection:<collection_id>`
    /// in one read scope.
    pub async fn decide_collection(
        &self,
        collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<NodeDecision> {
        if permissions.is_empty() {
            return Ok(NodeDecision::Granted);
        }
        Ok(self
            .decide_collection_while_enabled(collection_id, identity, permissions)
            .await?
            .unwrap_or(NodeDecision::Granted))
    }

    /// [`Self::decide_collection`] while NAC is enabled, `None` while it is
    /// not: each answer comes from the one snapshot, or scope, whose status it
    /// read.
    pub async fn decide_collection_while_enabled(
        &self,
        collection_id: &str,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<Option<NodeDecision>> {
        // Node arm first: if the in-memory edge snapshot grants every
        // requested permission on the node object, the collection check's
        // first union arm short-circuits to yes without touching storage.
        if let Some(grants) = self.edge.current() {
            let Some(outcomes) = grants.check_all_while_enabled(identity, permissions).await else {
                return Ok(None);
            };
            if outcomes.len() == permissions.len()
                && outcomes.iter().all(|outcome| matches!(outcome, Ok(true)))
            {
                return Ok(Some(NodeDecision::Granted));
            }
        }
        let decide = |outcomes: Option<Vec<acp::Result<bool>>>| {
            outcomes
                .map(|outcomes| NodeDecision::from_outcomes(permissions, checked(outcomes)))
                .transpose()
        };
        let scope = self
            .nac
            .begin_scope(true)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        let Some(scope) = scope else {
            return decide(
                self.nac
                    .check_collection_in_order_while_enabled(collection_id, identity, permissions)
                    .await,
            );
        };
        let scoped = self.scoped(scope.store());
        scoped
            .nac
            .load()
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        let decided = decide(
            scoped
                .nac
                .check_collection_in_order_while_enabled(collection_id, identity, permissions)
                .await,
        );
        drop(scoped);
        scope
            .commit()
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        decided
    }

    /// Whether `identity` holds any one of `permissions`, in one evaluation
    /// with one result cache and a fresh work budget per permission, read in
    /// one snapshot: the edge's copy when there is one, else a read scope.
    /// NAC that is not enabled grants them all.
    pub async fn check_any_permission(
        &self,
        identity: &Did,
        permissions: &[NodePermission],
    ) -> crate::Result<bool> {
        if let Some(grants) = self.edge.current() {
            return grants.check_any(identity, permissions).await;
        }
        let scope = self
            .nac
            .begin_scope(true)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        let Some(scope) = scope else {
            return Ok(self
                .nac
                .check_any(identity, permissions)
                .await
                .map_err(|error| Error::Acp(error.to_string()))?);
        };
        let scoped = self.scoped(scope.store());
        scoped
            .nac
            .load()
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        let granted = scoped
            .nac
            .check_any(identity, permissions)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        drop(scoped);
        scope
            .commit()
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        Ok(granted)
    }

    /// Check if an identity is an admin.
    pub async fn is_admin(&self, identity: &Did) -> crate::Result<bool> {
        if let Some(scope) = self
            .nac
            .begin_scope(true)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?
        {
            let scoped = self.scoped(scope.store());
            scoped
                .nac
                .load()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            let scoped: Box<dyn NacManagerApi> = Box::new(scoped);
            let result = scoped.is_admin(identity).await?;
            drop(scoped);
            scope
                .commit()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            return Ok(result);
        }

        Ok(self
            .nac
            .is_admin(identity)
            .await
            .map_err(|e| Error::Acp(format!("admin check failed: {}", e)))?)
    }

    /// Check if an identity is an admin based on stored relationships.
    pub async fn is_admin_persisted(&self, identity: &Did) -> crate::Result<bool> {
        if let Some(scope) = self
            .nac
            .begin_scope(true)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?
        {
            let scoped = self.scoped(scope.store());
            scoped
                .nac
                .load()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            let scoped: Box<dyn NacManagerApi> = Box::new(scoped);
            let result = scoped.is_admin_persisted(identity).await?;
            drop(scoped);
            scope
                .commit()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            return Ok(result);
        }

        Ok(self
            .nac
            .is_admin_persisted(identity)
            .await
            .map_err(|e| Error::Acp(format!("admin check failed: {}", e)))?)
    }

    /// Check if an identity is the owner.
    pub async fn is_owner(&self, identity: &Did) -> bool {
        self.nac.is_owner(identity).await
    }

    /// Enable NAC with the given owner.
    pub async fn enable(&self, owner: &Did) -> crate::Result<()> {
        if let Some(scope) = self
            .nac
            .begin_scope(false)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?
        {
            let scoped = self.scoped(scope.store());
            scoped
                .nac
                .load()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            let scoped: Box<dyn NacManagerApi> = Box::new(scoped);
            scoped.enable(owner).await?;
            drop(scoped);
            let news = self.news();
            news.owe(scope.store().as_ref(), false).await?;
            let guard = self.refresh_guard();
            scope
                .commit()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            news.tell(false);
            self.reload_after_commit(guard).await?;
            return Ok(());
        }

        self.nac
            .enable(owner)
            .await
            .map_err(|e| Error::Acp(format!("failed to enable NAC: {}", e)))?;
        self.tell(false);
        Ok(())
    }

    /// Purge all NAC state (dev mode only).
    pub async fn purge(&self, requestor: &Did) -> crate::Result<()> {
        if let Some(scope) = self
            .nac
            .begin_scope(false)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?
        {
            let scoped = self.scoped(scope.store());
            scoped
                .nac
                .load()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            let scoped: Box<dyn NacManagerApi> = Box::new(scoped);
            scoped.purge(requestor).await?;
            drop(scoped);
            let news = self.news();
            news.owe(scope.store().as_ref(), true).await?;
            let guard = self.refresh_guard();
            scope
                .commit()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            news.tell(true);
            self.reload_after_commit(guard).await?;
            return Ok(());
        }

        if !self.config.dev_mode {
            return Err(Error::Acp("NAC purge is only allowed in dev mode".into()).into());
        }

        if !self.is_admin(requestor).await? {
            return Err(Error::Acp("only admins can purge NAC".into()).into());
        }

        self.nac
            .purge()
            .await
            .map_err(|e| Error::Acp(format!("failed to purge NAC: {}", e)))?;
        self.tell(true);
        Ok(())
    }

    /// Add an admin relationship.
    pub async fn add_admin(&self, requestor: &Did, target: &Did) -> crate::Result<bool> {
        let asked = (requestor.clone(), target.clone());
        let written = self
            .in_write(move |manager| {
                let (requestor, target) = asked.clone();
                async move { manager.add_admin_direct(&requestor, &target).await }
            })
            .await?;
        if let Some(added) = written {
            return Ok(added);
        }
        self.add_admin_direct(requestor, target).await
    }

    /// [`add_admin`](Self::add_admin) on this manager's own store.
    async fn add_admin_direct(&self, requestor: &Did, target: &Did) -> crate::Result<bool> {
        Ok(self
            .nac
            .add_admin(requestor, target)
            .await
            .map_err(|error| Error::acp("add admin", error))?)
    }

    /// Remove an admin relationship.
    pub async fn remove_admin(&self, requestor: &Did, target: &Did) -> crate::Result<bool> {
        let asked = (requestor.clone(), target.clone());
        let written = self
            .in_write(move |manager| {
                let (requestor, target) = asked.clone();
                async move { manager.remove_admin_direct(&requestor, &target).await }
            })
            .await?;
        if let Some(removed) = written {
            return Ok(removed);
        }
        self.remove_admin_direct(requestor, target).await
    }

    /// [`remove_admin`](Self::remove_admin) on this manager's own store.
    async fn remove_admin_direct(&self, requestor: &Did, target: &Did) -> crate::Result<bool> {
        Ok(self
            .nac
            .remove_admin(requestor, target)
            .await
            .map_err(|error| Error::acp("remove admin", error))?)
    }

    /// Grant a specific permission to an identity.
    /// Every way `subject` holds each node permission, read in one snapshot.
    pub async fn explain_subject(
        &self,
        caller: &NacCaller,
        requestor: &Did,
        subject: &Did,
    ) -> crate::Result<Vec<acp::nac::PermissionProvenance>> {
        let refused = |error: acp::error::Error| match error {
            acp::error::Error::NotOwner { .. } => Error::PermissionDenied,
            other => Error::Acp(other.to_string()),
        };
        if let Some(scope) = self
            .nac
            .begin_scope(true)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?
        {
            let scoped = self.scoped(scope.store());
            scoped
                .nac
                .load()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            caller.served_while(scoped.nac.status().await)?;
            let result = scoped
                .nac
                .explain_subject(requestor, subject)
                .await
                .map_err(refused)?;
            drop(scoped);
            scope
                .commit()
                .await
                .map_err(|error| Error::Acp(error.to_string()))?;
            return Ok(result);
        }
        caller.served_while(self.nac.status().await)?;
        Ok(self
            .nac
            .explain_subject(requestor, subject)
            .await
            .map_err(refused)?)
    }

    pub async fn add_permission_grant(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool> {
        let asked = (requestor.clone(), target.clone());
        let written = self
            .in_write(move |manager| {
                let (requestor, target) = asked.clone();
                async move {
                    manager
                        .add_permission_grant_direct(&requestor, &target, permission)
                        .await
                }
            })
            .await?;
        if let Some(added) = written {
            return Ok(added);
        }
        self.add_permission_grant_direct(requestor, target, permission)
            .await
    }

    /// [`add_permission_grant`](Self::add_permission_grant) on this
    /// manager's own store.
    async fn add_permission_grant_direct(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool> {
        Ok(self
            .nac
            .add_permission_grant(requestor, target, permission)
            .await
            .map_err(|error| Error::acp("grant permission", error))?)
    }

    /// Revoke a specific permission from an identity.
    pub async fn remove_permission_grant(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool> {
        let asked = (requestor.clone(), target.clone());
        let written = self
            .in_write(move |manager| {
                let (requestor, target) = asked.clone();
                async move {
                    manager
                        .remove_permission_grant_direct(&requestor, &target, permission)
                        .await
                }
            })
            .await?;
        if let Some(removed) = written {
            return Ok(removed);
        }
        self.remove_permission_grant_direct(requestor, target, permission)
            .await
    }

    /// [`remove_permission_grant`](Self::remove_permission_grant) on this
    /// manager's own store.
    async fn remove_permission_grant_direct(
        &self,
        requestor: &Did,
        target: &Did,
        permission: NodePermission,
    ) -> crate::Result<bool> {
        Ok(self
            .nac
            .remove_permission_grant(requestor, target, permission)
            .await
            .map_err(|error| Error::acp("revoke permission", error))?)
    }

    /// Get the underlying NAC config.
    pub fn config(&self) -> &NacConfig {
        &self.config
    }

    /// Get NAC info for HTTP responses.
    pub async fn info(&self) -> NacInfo {
        let status = self.status().await;
        let owner = self.owner().await;

        NacInfo {
            status: status.to_string(),
            configured_enabled: self.config.enabled,
            dev_mode: self.config.dev_mode,
            owner: owner.map(|d| d.to_string()),
        }
    }
}

/// Information about NAC status for HTTP responses.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NacInfo {
    /// Current NAC status
    pub status: String,

    /// Whether NAC is configured to be enabled
    pub configured_enabled: bool,

    /// Whether dev mode is enabled
    pub dev_mode: bool,

    /// Owner DID if NAC is enabled
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

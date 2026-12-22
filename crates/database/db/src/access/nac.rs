use std::sync::Arc;

use crate::database::DB;
use crate::error::{Error, Result};
use acp::nac::{NodeDecision, NodePermission};
use defra_core::RequestContext;
use identity::Did;

/// The identity acting in `context`, the wildcard for an anonymous request or
/// an identity that is not a DID.
pub(crate) fn acting_did(context: &RequestContext) -> Option<Did> {
    context.identity().and_then(|value| Did::new(value).ok())
}

/// The context a base-shaped call runs in: [`RequestContext::ambient`], with
/// `identity` acting in it when the call names one.
pub(crate) fn ambient_as(identity: Option<&Did>) -> RequestContext {
    let context = RequestContext::ambient();
    match identity {
        Some(identity) => context.with_identity(Some(identity.to_string())),
        None => context,
    }
}

/// Authorization carried into a page-oriented maintenance transaction so each
/// write attempt validates its collection permission inside that transaction.
#[derive(Clone)]
pub(crate) struct CollectionTxnAuth {
    nac: Arc<dyn crate::NacManagerApi>,
    node_did: Option<Did>,
    identity: Option<Did>,
    permission: NodePermission,
    /// What the request is refused with while NAC is off
    /// ([`DB::refused_while_off`]).
    refused_while_off: Option<crate::DevelopmentOperation>,
}

impl CollectionTxnAuth {
    pub(crate) async fn check_in_txn(
        &self,
        view: datastore::NamespaceView,
        collection_id: &str,
    ) -> Result<()> {
        self.check_target_in_txn(view, Some(collection_id)).await
    }

    /// A missing collection needs the node permission before reporting it missing.
    pub(crate) async fn check_target_in_txn(
        &self,
        view: datastore::NamespaceView,
        collection_id: Option<&str>,
    ) -> Result<()> {
        let node = self.identity.is_some() && self.identity == self.node_did;
        if node && self.refused_while_off.is_none() {
            return Ok(());
        }
        let wildcard;
        let identity = match self.identity.as_ref() {
            Some(identity) => identity,
            None => {
                wildcard = Did::wildcard();
                &wildcard
            }
        };
        let permissions = self.permission.go_order();
        if let Some(operation) = self.refused_while_off {
            let asked: &[NodePermission] = if node { &[] } else { &permissions };
            let view = Some(view);
            return decide_required(&*self.nac, view, collection_id, identity, asked, operation)
                .await;
        }
        let decision = match collection_id {
            Some(id) => {
                self.nac
                    .decide_collection_in_txn(view, id, identity, &permissions)
                    .await
            }
            None => self.nac.decide_in_txn(view, identity, &permissions).await,
        }
        .map_err(|error| Error::Acp(error.to_string()))?;
        authorized(decision)
    }

    pub(crate) async fn clear_relations_in_txn(
        &self,
        view: datastore::NamespaceView,
        collection_ids: &[String],
    ) -> Result<()> {
        self.nac
            .clear_collection_relations_in_txn(view, collection_ids)
            .await?;
        Ok(())
    }
}

impl DB {
    /// Build a transaction-bound collection authorization handle for
    /// page-oriented maintenance operations, or `None` when NAC is absent,
    /// which refuses a request that requires it.
    pub(crate) fn collection_txn_auth(
        &self,
        context: &RequestContext,
        permission: NodePermission,
    ) -> Result<Option<CollectionTxnAuth>> {
        let Some(nac) = self.nac_manager() else {
            return self.allowed_while_off(context).map(|()| None);
        };
        Ok(Some(CollectionTxnAuth {
            nac,
            node_did: self.node_did(),
            identity: acting_did(context),
            permission,
            refused_while_off: self.refused_while_off(context),
        }))
    }

    /// Whether `context` is refused while node access control is off: it
    /// requires it ([`RequestContext::with_node_acp_required`]) and the node
    /// is not in development mode, which serves every caller then.
    pub(crate) fn requires_node_acp(&self, context: &RequestContext) -> bool {
        context.node_acp_required() && !self.options().development
    }

    /// What `context` is refused with while node access control is off; `None`
    /// for one served then ([`Self::requires_node_acp`]).
    pub(crate) fn refused_while_off(
        &self,
        context: &RequestContext,
    ) -> Option<crate::DevelopmentOperation> {
        self.requires_node_acp(context)
            .then(|| crate::DevelopmentOperation::of_required(context))
    }

    /// What node access control being off means for `context`: everyone may go
    /// on, except a request that requires it.
    pub(crate) fn allowed_while_off(&self, context: &RequestContext) -> Result<()> {
        match self.refused_while_off(context) {
            Some(operation) => Err(Error::DevelopmentModeRequired(operation)),
            None => Ok(()),
        }
    }

    /// Whether node access control decides this node's requests now.
    pub async fn node_acp_enabled(&self) -> bool {
        match self.nac_manager() {
            Some(nac) => nac.is_enabled().await,
            None => false,
        }
    }

    /// Whether `context` requires node access control and is served without
    /// it, which only development mode does.
    pub async fn serves_unguarded(&self, context: &RequestContext) -> bool {
        context.node_acp_required() && self.options().development && !self.node_acp_enabled().await
    }

    /// Refuses a request that requires node access control while it is off,
    /// for an operation that asks for no node permission of its own.
    pub async fn require_node_acp(&self, context: &RequestContext) -> Result<()> {
        match self.requires_node_acp(context) {
            true => {
                self.check_required_node_permissions(context, None, None, &[])
                    .await
            }
            false => Ok(()),
        }
    }

    /// [`Self::require_node_acp`] read in the transaction `view` belongs to.
    /// Every later decision of that transaction reads the same status, and
    /// turning node access control off before it commits aborts its commit.
    pub(crate) async fn require_node_acp_in_txn(
        &self,
        context: &RequestContext,
        view: datastore::NamespaceView,
    ) -> Result<()> {
        match self.requires_node_acp(context) {
            true => {
                self.check_required_node_permissions(context, Some(view), None, &[])
                    .await
            }
            false => Ok(()),
        }
    }

    /// [`Self::check_node_access_as`] read in the transaction `view` belongs
    /// to: [`NodePermission::go_order`] decided in one call.
    pub(crate) async fn check_node_access_in_txn(
        &self,
        context: &RequestContext,
        view: datastore::NamespaceView,
        permission: NodePermission,
    ) -> Result<()> {
        self.check_node_permissions_in_txn(context, view, &permission.go_order())
            .await
    }

    /// `permissions` read in the transaction `view` belongs to, decided in
    /// order in one call: refused names the first one missing.
    pub(crate) async fn check_node_permissions_in_txn(
        &self,
        context: &RequestContext,
        view: datastore::NamespaceView,
        permissions: &[NodePermission],
    ) -> Result<()> {
        if self.requires_node_acp(context) {
            return self
                .check_required_node_permissions(context, Some(view), None, permissions)
                .await;
        }
        let identity = acting_did(context);
        match self
            .decide_node_permissions_in_txn(view, identity.as_ref(), permissions)
            .await?
        {
            Some(decided) => authorized(decided),
            None => Ok(()),
        }
    }

    /// What `identity` (the wildcard when `None`) holds of `permissions`,
    /// decided in order in one call, read in the transaction `view` belongs
    /// to; `None` when the database has no node access control. The node's
    /// own identity holds every permission (Go's `checkNodeAccess`).
    pub(crate) async fn decide_node_permissions_in_txn(
        &self,
        view: datastore::NamespaceView,
        identity: Option<&Did>,
        permissions: &[NodePermission],
    ) -> Result<Option<NodeDecision>> {
        let Some(nac) = self.nac_manager() else {
            return Ok(None);
        };
        if identity.is_some_and(|identity| self.node_did().as_ref() == Some(identity)) {
            return Ok(Some(NodeDecision::Granted));
        }
        let wildcard;
        let identity = match identity {
            Some(identity) => identity,
            None => {
                wildcard = Did::wildcard();
                &wildcard
            }
        };
        nac.decide_in_txn(view, identity, permissions)
            .await
            .map(Some)
            .map_err(|error| Error::Acp(error.to_string()))
    }

    /// `permissions` read in the transaction `view` belongs to, decided in
    /// order in one call against `collection:<collection_id>`: refused names
    /// the first one missing.
    pub(crate) async fn check_collection_access_in_txn(
        &self,
        context: &RequestContext,
        view: datastore::NamespaceView,
        collection_id: &str,
        permission: NodePermission,
    ) -> Result<()> {
        self.check_collection_permissions_in_txn(
            context,
            view,
            collection_id,
            &permission.go_order(),
        )
        .await
    }

    /// `permissions` read in the transaction `view` belongs to, decided in
    /// order in one call against `collection:<collection_id>`: refused names
    /// the first one missing.
    pub(crate) async fn check_collection_permissions_in_txn(
        &self,
        context: &RequestContext,
        view: datastore::NamespaceView,
        collection_id: &str,
        permissions: &[NodePermission],
    ) -> Result<()> {
        if self.requires_node_acp(context) {
            return self
                .check_required_node_permissions(
                    context,
                    Some(view),
                    Some(collection_id),
                    permissions,
                )
                .await;
        }
        let identity = acting_did(context);
        match self
            .decide_collection_permissions_in_txn(
                view,
                collection_id,
                identity.as_ref(),
                permissions,
            )
            .await?
        {
            Some(decided) => authorized(decided),
            None => Ok(()),
        }
    }

    /// [`Self::check_collection_access_in_txn`] when `collection_id` names a
    /// live collection, else [`Self::check_node_access_in_txn`] on the node
    /// object (so a missing collection still refuses an unauthorized caller
    /// before reporting not-found).
    pub(crate) async fn check_collection_or_node_access_in_txn(
        &self,
        context: &RequestContext,
        view: datastore::NamespaceView,
        collection_id: Option<&str>,
        permission: NodePermission,
    ) -> Result<()> {
        match collection_id.filter(|id| !id.is_empty()) {
            Some(collection_id) => {
                self.check_collection_access_in_txn(context, view, collection_id, permission)
                    .await
            }
            None => {
                self.check_node_access_in_txn(context, view, permission)
                    .await
            }
        }
    }

    /// [`Self::check_collection_permissions_in_txn`] when `collection_id`
    /// names a live collection, else [`Self::check_node_permissions_in_txn`].
    pub(crate) async fn check_collection_or_node_permissions_in_txn(
        &self,
        context: &RequestContext,
        view: datastore::NamespaceView,
        collection_id: Option<&str>,
        permissions: &[NodePermission],
    ) -> Result<()> {
        match collection_id.filter(|id| !id.is_empty()) {
            Some(collection_id) => {
                self.check_collection_permissions_in_txn(context, view, collection_id, permissions)
                    .await
            }
            None => {
                self.check_node_permissions_in_txn(context, view, permissions)
                    .await
            }
        }
    }

    /// What `identity` (the wildcard when `None`) holds of `permissions` on
    /// `collection:<collection_id>`, decided in order in one call, read in the
    /// transaction `view` belongs to; `None` when the database has no node
    /// access control. The node's own identity holds every permission.
    pub(crate) async fn decide_collection_permissions_in_txn(
        &self,
        view: datastore::NamespaceView,
        collection_id: &str,
        identity: Option<&Did>,
        permissions: &[NodePermission],
    ) -> Result<Option<NodeDecision>> {
        let Some(nac) = self.nac_manager() else {
            return Ok(None);
        };
        if identity.is_some_and(|identity| self.node_did().as_ref() == Some(identity)) {
            return Ok(Some(NodeDecision::Granted));
        }
        let wildcard;
        let identity = match identity {
            Some(identity) => identity,
            None => {
                wildcard = Did::wildcard();
                &wildcard
            }
        };
        nac.decide_collection_in_txn(view, collection_id, identity, permissions)
            .await
            .map(Some)
            .map_err(|error| Error::Acp(error.to_string()))
    }

    /// [`Self::check_node_access_as`] for `identity`, or for the identity
    /// acting in [`RequestContext::ambient`] when there is none.
    pub async fn check_node_access(
        &self,
        identity: Option<&Did>,
        permission: NodePermission,
    ) -> Result<()> {
        self.check_node_access_as(&ambient_as(identity), permission)
            .await
    }

    /// Whether the identity acting in `context` holds any one of
    /// `permissions` on the node, in one evaluation: the node's own identity
    /// always holds them all.
    pub async fn check_any_node_access_as(
        &self,
        context: &RequestContext,
        permissions: &[NodePermission],
    ) -> Result<bool> {
        if self.requires_node_acp(context) {
            return self.holds_any_required(context, None, permissions).await;
        }
        let Some(nac) = self.nac_manager() else {
            return Ok(true);
        };
        if !nac.is_enabled().await {
            return Ok(true);
        }
        let identity = acting_did(context);
        if self
            .node_did()
            .is_some_and(|owner| identity.as_ref() == Some(&owner))
        {
            return Ok(true);
        }
        let identity = identity.unwrap_or_else(Did::wildcard);
        nac.check_any_permission(&identity, permissions).await
    }

    /// Whether the identity acting in `context` holds any one of
    /// `permissions` on the node, read in the transaction `view` belongs to
    /// in one evaluation. The node's own identity always holds them all.
    pub(crate) async fn check_any_node_permission_in_txn(
        &self,
        context: &RequestContext,
        view: datastore::NamespaceView,
        permissions: &[NodePermission],
    ) -> Result<bool> {
        if self.requires_node_acp(context) {
            return self
                .holds_any_required(context, Some(view), permissions)
                .await;
        }
        let Some(nac) = self.nac_manager() else {
            return Ok(true);
        };
        let identity = acting_did(context);
        if self
            .node_did()
            .is_some_and(|owner| identity.as_ref() == Some(&owner))
        {
            return Ok(true);
        }
        let identity = identity.unwrap_or_else(Did::wildcard);
        if let Some(granted) = nac.decide_any_in_txn(view, &identity, permissions).await? {
            return Ok(granted);
        }
        // A manager that cannot bind the deciding transaction (its store is
        // separate from the database's) decides nothing here. A grant or
        // revoke committed after a read outside the transaction would not
        // abort this add, so an anonymous add could commit past its revoked
        // grant. With NAC not enabled there is nothing to decide: the add is
        // allowed, as it is without a manager.
        if nac.is_enabled().await {
            return Err(Error::Nac(crate::nac::error::Error::UnboundTransaction {
                operation: "decides a collection add",
            }));
        }
        Ok(true)
    }

    /// Record `owner` as the collection `object_id`'s `owner` in the
    /// transaction `view` belongs to, when NAC is enabled there. An owner
    /// write through this node occurs only for a named, non-node identity
    /// when NAC is on, so a node that enables NAC later keeps its older
    /// collections ownerless.
    pub(crate) async fn record_collection_owners_in_txn(
        &self,
        view: datastore::NamespaceView,
        object_ids: &[String],
        owner: &Did,
    ) -> Result<()> {
        let Some(nac) = self.nac_manager() else {
            return Ok(());
        };
        if object_ids.is_empty() {
            return Ok(());
        }
        // NAC's write runs in the creating transaction or not at all: a
        // manager that cannot bind one (a store the node did not build bound)
        // fails here when NAC is enabled instead of committing an owner
        // outside it. With NAC not enabled there is no owner to record.
        if nac
            .record_collection_owners_in_txn(view, object_ids, owner)
            .await?
            .is_none()
            && nac.is_enabled().await
        {
            return Err(Error::Nac(crate::nac::error::Error::UnboundTransaction {
                operation: "adds a collection",
            }));
        }
        Ok(())
    }

    /// Check NAC permission for the identity acting in `context` before
    /// proceeding with a node-level operation. Matches Go's
    /// `db.checkNodeAccess()` pattern.
    ///
    /// Returns `Ok(())` when NAC is not configured or not enabled (all
    /// operations allowed), or when the identity holds the permission.
    /// Returns `Error::NotAuthorized` naming the first of
    /// [`NodePermission::go_order`] the identity lacks.
    pub async fn check_node_access_as(
        &self,
        context: &RequestContext,
        permission: NodePermission,
    ) -> Result<()> {
        self.check_node_permissions_as(context, &permission.go_order())
            .await
    }

    /// Check `permissions` in order on the node object for the identity acting
    /// in `context`, in one evaluation. A context that requires node access
    /// control ([`RequestContext::with_node_acp_required`]) is refused while
    /// it is off, outside development mode.
    pub async fn check_node_permissions_as(
        &self,
        context: &RequestContext,
        permissions: &[NodePermission],
    ) -> Result<()> {
        if self.requires_node_acp(context) {
            return self
                .check_required_node_permissions(context, None, None, permissions)
                .await;
        }
        let nac = match self.nac_manager() {
            Some(nac) => nac,
            None => return Ok(()),
        };
        if !nac.is_enabled().await {
            return Ok(());
        }
        let resolved = acting_did(context);
        // Node's own identity always has access (mirrors Go db_nac.go).
        if let Some(node) = self.node_did() {
            if resolved.as_ref() == Some(&node) {
                return Ok(());
            }
        }
        let did = resolved.unwrap_or_else(Did::wildcard);
        let decided = nac
            .decide(&did, permissions)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        authorized(decided)
    }

    /// `permissions` in order, on `collection` when it names one and else on
    /// the node, for a context that requires node access control: read in the
    /// transaction `view` belongs to when it gives one. The status and the
    /// decision come from one read. The node's own identity holds every
    /// permission, so only the status is asked for it.
    async fn check_required_node_permissions(
        &self,
        context: &RequestContext,
        view: Option<datastore::NamespaceView>,
        collection: Option<&str>,
        permissions: &[NodePermission],
    ) -> Result<()> {
        let operation = crate::DevelopmentOperation::of_required(context);
        let Some(nac) = self.nac_manager() else {
            return Err(Error::DevelopmentModeRequired(operation));
        };
        let resolved = acting_did(context);
        let asked = match resolved.is_some() && resolved == self.node_did() {
            true => &[],
            false => permissions,
        };
        let did = resolved.unwrap_or_else(Did::wildcard);
        decide_required(&*nac, view, collection, &did, asked, operation).await
    }

    /// Whether the identity acting in a context that requires node access
    /// control holds any one of `permissions` on the node.
    async fn holds_any_required(
        &self,
        context: &RequestContext,
        view: Option<datastore::NamespaceView>,
        permissions: &[NodePermission],
    ) -> Result<bool> {
        if permissions.is_empty() {
            self.check_required_node_permissions(context, view, None, &[])
                .await?;
            return Ok(false);
        }
        for permission in permissions {
            match self
                .check_required_node_permissions(
                    context,
                    view.clone(),
                    None,
                    std::slice::from_ref(permission),
                )
                .await
            {
                Ok(()) => return Ok(true),
                Err(Error::NotAuthorized { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    }

    /// Check [`NodePermission::go_order`] for `permission` against
    /// `collection:<collection_id>` (node arm first, then collection
    /// relations), in one evaluation.
    pub async fn check_collection_access_as(
        &self,
        context: &RequestContext,
        collection_id: &str,
        permission: NodePermission,
    ) -> Result<()> {
        self.check_collection_permissions_as(context, collection_id, &permission.go_order())
            .await
    }

    /// Check `permissions` in order against `collection:<collection_id>`
    /// (node arm first, then collection relations), in one evaluation.
    pub async fn check_collection_permissions_as(
        &self,
        context: &RequestContext,
        collection_id: &str,
        permissions: &[NodePermission],
    ) -> Result<()> {
        if self.requires_node_acp(context) {
            return self
                .check_required_node_permissions(context, None, Some(collection_id), permissions)
                .await;
        }
        let nac = match self.nac_manager() {
            Some(nac) => nac,
            None => return Ok(()),
        };
        if !nac.is_enabled().await {
            return Ok(());
        }
        let resolved = acting_did(context);
        // Node's own identity always has access (mirrors Go db_nac.go).
        if let Some(node) = self.node_did() {
            if resolved.as_ref() == Some(&node) {
                return Ok(());
            }
        }
        let did = resolved.unwrap_or_else(Did::wildcard);
        let decided = nac
            .decide_collection(collection_id, &did, permissions)
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        authorized(decided)
    }

    /// [`Self::check_collection_access_as`] when `collection_id` names a live
    /// collection, else [`Self::check_node_access_as`].
    pub async fn check_collection_or_node_access_as(
        &self,
        context: &RequestContext,
        collection_id: Option<&str>,
        permission: NodePermission,
    ) -> Result<()> {
        match collection_id.filter(|id| !id.is_empty()) {
            Some(collection_id) => {
                self.check_collection_access_as(context, collection_id, permission)
                    .await
            }
            None => self.check_node_access_as(context, permission).await,
        }
    }

    /// [`Self::check_collection_permissions_as`] when `collection_id` names a
    /// live collection, else [`Self::check_node_permissions_as`].
    pub async fn check_collection_or_node_permissions_as(
        &self,
        context: &RequestContext,
        collection_id: Option<&str>,
        permissions: &[NodePermission],
    ) -> Result<()> {
        match collection_id.filter(|id| !id.is_empty()) {
            Some(collection_id) => {
                self.check_collection_permissions_as(context, collection_id, permissions)
                    .await
            }
            None => self.check_node_permissions_as(context, permissions).await,
        }
    }
}

/// `permissions` in order for `identity`, on `collection` or on the node,
/// refused as `operation` while NAC is off: status and grants from one read, in
/// the transaction `view` belongs to when NAC can bind it.
async fn decide_required(
    nac: &dyn crate::NacManagerApi,
    view: Option<datastore::NamespaceView>,
    collection: Option<&str>,
    identity: &Did,
    permissions: &[NodePermission],
    operation: crate::DevelopmentOperation,
) -> Result<()> {
    let view = view.filter(|_| nac.binds_transactions());
    let decided = match (view, collection) {
        (Some(view), Some(collection)) => {
            nac.decide_collection_bound_in_txn(view, collection, identity, permissions, true)
                .await
        }
        (Some(view), None) => {
            nac.decide_bound_in_txn(view, identity, permissions, true)
                .await
        }
        (None, Some(collection)) => {
            nac.decide_collection_while_enabled(collection, identity, permissions)
                .await
        }
        (None, None) => nac.decide_while_enabled(identity, permissions).await,
    }
    .map_err(|error| Error::Acp(error.to_string()))?;
    decided.map_or_else(
        || Err(Error::DevelopmentModeRequired(operation)),
        authorized,
    )
}

/// `decided` as the access it allows: refused names the permission missing.
pub(crate) fn authorized(decided: NodeDecision) -> Result<()> {
    match decided {
        NodeDecision::Granted => Ok(()),
        NodeDecision::Refused(permission) => Err(Error::NotAuthorized {
            permission: permission.as_str().to_string(),
        }),
    }
}

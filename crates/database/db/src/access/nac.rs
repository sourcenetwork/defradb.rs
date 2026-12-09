use crate::database::DB;
use crate::error::{Error, Result};
use acp::nac::{NodeDecision, NodePermission};
use defra_core::RequestContext;
use identity::Did;
use storage::corekv::Store;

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

impl<S> DB<S>
where
    S: Store,
{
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
            .decide(&did, &permission.go_order())
            .await
            .map_err(|error| Error::Acp(error.to_string()))?;
        authorized(decided)
    }
}

/// `decided` as the access it allows: refused names the permission missing.
fn authorized(decided: NodeDecision) -> Result<()> {
    match decided {
        NodeDecision::Granted => Ok(()),
        NodeDecision::Refused(permission) => Err(Error::NotAuthorized {
            permission: permission.as_str().to_string(),
        }),
    }
}

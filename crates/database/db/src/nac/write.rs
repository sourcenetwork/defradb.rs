//! NAC writes that decide in the write they make: each try runs on a manager
//! over a fresh write scope, through the store's one retry policy, so a grant,
//! a revocation or a status change that commits first fails the commit and
//! the decision runs again on what committed.

use std::future::Future;
use std::sync::Arc;

use acp::nac::{NacStatus, NodePermission};
use acp::ZanzibarStore;
use defra_core::thread_bounds::{MaybeSend, MaybeSendSync};
use identity::Did;

use super::{Error, NacCaller, NacManager};

/// What a NAC relationship grants: admin, or one node permission.
#[derive(Debug, Clone, Copy)]
pub enum NacRelation {
    Admin,
    Permission(NodePermission),
}

/// Whether a relationship change adds the relationship or removes it.
#[derive(Debug, Clone, Copy)]
pub enum NacChange {
    Add,
    Remove,
}

impl NacChange {
    /// The node permission the caller needs for this change.
    fn permission(self) -> NodePermission {
        match self {
            NacChange::Add => NodePermission::NacRelationAdd,
            NacChange::Remove => NodePermission::NacRelationDelete,
        }
    }
}

/// The target actor of a relationship change, as given.
#[derive(Debug, Clone)]
pub enum NacTarget {
    /// The empty string: no target at all.
    Empty,
    /// A DID, or `*` for everyone.
    Actor(Did),
    /// Something given that is neither a DID nor `*`.
    NotADid,
}

impl NacTarget {
    /// `target`, as a relationship change reads it.
    pub fn parse(target: &str) -> Self {
        match target {
            "" => NacTarget::Empty,
            "*" => NacTarget::Actor(Did::wildcard()),
            did => Did::new(did).map_or(NacTarget::NotADid, NacTarget::Actor),
        }
    }
}

/// A relationship change as asked, parsed but not yet checked: the relation
/// is `None` when it named nothing the policy has.
#[derive(Debug, Clone)]
pub struct NacRelationshipRequest {
    pub change: NacChange,
    pub relation: Option<NacRelation>,
    pub target: NacTarget,
}

/// The winning try's value with the status and owner it committed.
#[cfg(not(target_arch = "wasm32"))]
type Committed<T> = (T, NacStatus, Option<Did>);

impl<S> NacManager<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    /// Runs `op` on a manager over a fresh write scope per try, then reloads
    /// the committed status and owner; nothing after the commit can fail it.
    /// `None` when the store has no scopes of its own and the caller writes
    /// through it directly.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) async fn in_write<T, F, Fut>(&self, op: F) -> crate::Result<Option<T>>
    where
        T: MaybeSend + 'static,
        F: NacWrite<Fut> + MaybeSendSync + 'static,
        Fut: Future<Output = crate::Result<T>> + MaybeSend + 'static,
    {
        let config = self.config.clone();
        let transaction_store_bound = self.transaction_store_bound;
        let op = Arc::new(op);
        // The attempt runs over a store of its own, with a policy snapshot of
        // its own: a body this try writes is not published to the shared
        // snapshot until the commit succeeds (the reload below), so an
        // aborted attempt leaves the shared cache as it was.
        let attempt = move |store: Arc<dyn ZanzibarStore>| {
            let manager = Arc::new(NacManager {
                nac: Arc::new(acp::nac::NodeACP::new(store)),
                config: config.clone(),
                transaction_store_bound,
                edge: Arc::new(super::edge::EdgeGrants::new()),
            });
            let op = Arc::clone(&op);
            async move {
                manager.nac.load().await.map_err(acp_error)?;
                let value = op(Arc::clone(&manager)).await?;
                Ok::<_, crate::Error>((
                    value,
                    manager.nac.status().await,
                    manager.nac.owner().await,
                ))
            }
        };
        let guard = self.refresh_guard();
        let outcome = match self
            .nac
            .transact::<Committed<T>, crate::Error, _, _>(self.config.attempts(), attempt)
            .await
        {
            Ok(outcome) => outcome,
            Err(error) if error.is_conflict() => {
                guard.refreshed();
                return Err(Error::Conflict(error.to_string()).into());
            }
            Err(error) => {
                if matches!(error, acp::Error::ScopeRefusalType) {
                    guard.refreshed();
                }
                return Err(acp_error(error).into());
            }
        };
        match outcome {
            None => {
                guard.refreshed();
                Ok(None)
            }
            Some(Ok((value, status, owner))) => {
                // A reload reads the newest committed state, so a later write
                // that published first is never overwritten; only when it
                // fails does the state this try committed stand in.
                if let Err(error) = self.nac.load().await {
                    tracing::warn!(%error, "NAC reload after a committed write failed");
                    self.nac.publish(status, owner);
                }
                self.refresh_edge().await;
                guard.refreshed();
                Ok(Some(value))
            }
            Some(Err(refusal)) => {
                guard.refreshed();
                Err(refusal)
            }
        }
    }

    /// No wasm store runs NAC's tries (`ZanzibarStore::transact` keeps its
    /// default there), so the caller always writes through its own scope.
    #[cfg(target_arch = "wasm32")]
    pub(super) async fn in_write<T, F, Fut>(&self, _op: F) -> crate::Result<Option<T>>
    where
        T: MaybeSend + 'static,
        F: NacWrite<Fut> + MaybeSendSync + 'static,
        Fut: Future<Output = crate::Result<T>> + MaybeSend + 'static,
    {
        Ok(None)
    }

    /// Make `request` for `caller`, deciding in the write. Whether the
    /// relationship was there before.
    pub async fn change_relationship_as(
        &self,
        caller: &NacCaller,
        request: &NacRelationshipRequest,
    ) -> crate::Result<bool> {
        let asked = (caller.clone(), request.clone());
        let decided = self
            .in_write(move |manager| {
                let (caller, request) = asked.clone();
                async move { manager.decide_relationship(&caller, &request).await }
            })
            .await?;
        match decided {
            Some(existed) => Ok(existed),
            None => Ok(self.decide_relationship(caller, request).await?),
        }
    }

    /// Go's checks in Go's order on this manager's store: NAC set up, the
    /// caller's permission for the change, NAC on, an identity acting, a
    /// target given, the relation, the target; then the change, which checks
    /// that the identity manages the relation. A removal for a target that
    /// is no DID finds nothing to take, but an empty target is refused, so it
    /// never reaches the wildcard (`proofs/tla/NodeAcpOps.tla`,
    /// `proofs/lean/NacRelationship.lean`).
    async fn decide_relationship(
        &self,
        caller: &NacCaller,
        request: &NacRelationshipRequest,
    ) -> crate::Result<bool> {
        if self.nac.status().await == NacStatus::NotConfigured {
            return Err(Error::NotConfigured.into());
        }
        let change = request.change;
        self.require(caller, change.permission()).await?;
        if self.nac.status().await != NacStatus::Enabled {
            return Err(Error::NotEnabled.into());
        }
        let requestor = caller.identity.as_ref().ok_or(Error::RequiresIdentity)?;
        if matches!(request.target, NacTarget::Empty) {
            return Err(Error::TargetActorEmpty.into());
        }
        let relation = request.relation.ok_or(Error::RelationNotInResource)?;
        let target = match (&request.target, change) {
            (NacTarget::Actor(target), _) => target,
            (_, NacChange::Add) => return Err(Error::InvalidActor.into()),
            (_, NacChange::Remove) => return Ok(false),
        };
        match (change, relation) {
            (NacChange::Add, NacRelation::Admin) => Ok(self
                .add_admin_direct(requestor, target)
                .await
                .map(|added| !added)?),
            (NacChange::Add, NacRelation::Permission(permission)) => Ok(self
                .add_permission_grant_direct(requestor, target, permission)
                .await
                .map(|added| !added)?),
            (NacChange::Remove, NacRelation::Admin) => {
                Ok(self.remove_admin_direct(requestor, target).await?)
            }
            (NacChange::Remove, NacRelation::Permission(permission)) => Ok(self
                .remove_permission_grant_direct(requestor, target, permission)
                .await?),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn acp_error(error: impl std::fmt::Display) -> Error {
    Error::Acp(error.to_string())
}

pub(super) trait NacWrite<Output>: Fn(Arc<NacManager<dyn ZanzibarStore>>) -> Output {}

impl<Write, Output> NacWrite<Output> for Write where
    Write: Fn(Arc<NacManager<dyn ZanzibarStore>>) -> Output + ?Sized
{
}

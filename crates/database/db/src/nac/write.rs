//! NAC writes that decide in the write they make: each try runs on a manager
//! over a fresh write scope, through the store's one retry policy, so a grant,
//! a revocation or a status change that commits first fails the commit and
//! the decision runs again on what committed.

use std::future::Future;
use std::sync::Arc;

use acp::nac::{NacStatus, NodePermission, COLLECTION_READER_RELATION};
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

/// Whether `target` names a concrete actor a collection relation can be
/// stored for: never `*`, and never a `did:key:` whose key portion is empty or
/// only whitespace, which `Did::new` accepts because it checks the prefix
/// alone. A provider DID (`did:opk:`) carries no key portion and is accepted
/// as `Did::new` accepts it.
fn collection_target(target: &Did) -> Option<&Did> {
    if target.is_wildcard() {
        return None;
    }
    match target.key_portion() {
        Some(portion) if portion.trim().is_empty() => None,
        _ => Some(target),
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

/// The grantable relations on a collection's own access-control object.
/// Only `reader` is grantable; `owner` is recorded by the add alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NacCollectionRelation {
    Reader,
}

impl NacCollectionRelation {
    /// Parse a collection relation name accepted by the relationship call.
    pub fn parse(relation: &str) -> Option<Self> {
        match relation {
            COLLECTION_READER_RELATION => Some(Self::Reader),
            _ => None,
        }
    }
}

/// A collection relationship change as asked, parsed but not yet checked:
/// `relation` is `None` when it named anything other than `reader`.
#[derive(Debug, Clone)]
pub struct NacCollectionRelationshipRequest {
    pub change: NacChange,
    pub collection: String,
    pub relation: Option<NacCollectionRelation>,
    pub target: NacTarget,
}

/// The collection a collection relationship names, as its in-transaction
/// lookup found it.
#[derive(Debug)]
pub enum NacCollectionLookup {
    /// The collection's access-control object ID (its collection ID).
    Found(String),
    /// No collection has the name, or no name was given.
    Missing,
    /// The collection's stored definition could not be read. `object_id` is
    /// its collection ID as the name and version indexes give it without the
    /// definition, so its owner can still be recognised from the relation
    /// store and told why; `Ok(None)` when the indexes name no collection ID.
    Unreadable {
        error: crate::Error,
        object_id: crate::Result<Option<String>>,
    },
}

/// The winning try's value with the status and owner it committed.
#[cfg(not(target_arch = "wasm32"))]
type Committed<T> = (T, NacStatus, Option<Did>);

#[cfg(not(target_arch = "wasm32"))]
type CommittedMeta = (NacStatus, Option<Did>);

#[cfg(not(target_arch = "wasm32"))]
fn split_committed<T>(
    outcome: acp::Result<Option<crate::Result<Committed<T>>>>,
) -> (Option<T>, acp::Result<Option<crate::Result<CommittedMeta>>>) {
    match outcome {
        Ok(Some(Ok((value, status, owner)))) => (Some(value), Ok(Some(Ok((status, owner))))),
        Ok(Some(Err(refusal))) => (None, Ok(Some(Err(refusal)))),
        Ok(None) => (None, Ok(None)),
        Err(error) => (None, Err(error)),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn build_attempt_manager(
    store: Arc<dyn acp::ZanzibarStore>,
    config: super::NacConfig,
    transaction_store_bound: bool,
) -> Arc<NacManager> {
    Arc::new(NacManager {
        nac: Arc::new(acp::nac::NodeACP::new(store)),
        config,
        transaction_store_bound,
        edge: Arc::new(super::edge::EdgeGrants::new()),
        watch: None,
    })
}

#[cfg(not(target_arch = "wasm32"))]
async fn read_committed_meta(manager: &NacManager) -> CommittedMeta {
    (manager.nac.status().await, manager.nac.owner().await)
}

impl NacManager {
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
        self.in_write_and(op, |_: &T| None).await
    }

    /// [`Self::in_write`], telling listeners what `news` makes of the value
    /// that commits: whether node access control went off, or `None` for no
    /// news. It is told as the commit lands, before the reload, so neither a
    /// failed reload nor a caller that drops the write loses it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) async fn in_write_and<T, F, Fut, News>(
        &self,
        op: F,
        news: News,
    ) -> crate::Result<Option<T>>
    where
        T: MaybeSend + 'static,
        F: NacWrite<Fut> + MaybeSendSync + 'static,
        News: NacNews<T> + MaybeSendSync + 'static,
        Fut: Future<Output = crate::Result<T>> + MaybeSend + 'static,
    {
        let config = self.config.clone();
        let transaction_store_bound = self.transaction_store_bound;
        let op = Arc::new(op);
        let (telling, news) = (self.news(), Arc::new(news));
        let owed = (telling.clone(), Arc::clone(&news));
        // The attempt runs over a store of its own, with a policy snapshot of
        // its own: a body this try writes is not published to the shared
        // snapshot until the commit succeeds (the reload below), so an
        // aborted attempt leaves the shared cache as it was.
        let attempt = move |store: Arc<dyn acp::ZanzibarStore>| {
            let (telling, news) = owed.clone();
            let manager =
                build_attempt_manager(Arc::clone(&store), config.clone(), transaction_store_bound);
            let op = Arc::clone(&op);
            async move {
                manager.nac.load().await.map_err(acp_error)?;
                let value = op(Arc::clone(&manager)).await?;
                if let Some(went_off) = news(&value) {
                    telling.owe(store.as_ref(), went_off).await?;
                }
                let (status, owner) = read_committed_meta(&manager).await;
                Ok::<_, crate::Error>((value, status, owner))
            }
        };
        let guard = self.refresh_guard();
        let outcome = self
            .nac
            .transact::<Committed<T>, crate::Error, _, _>(self.config.attempts(), attempt)
            .await;
        let (value, meta) = split_committed(outcome);
        if let Some(went_off) = value.as_ref().and_then(|value| news(value)) {
            telling.tell(went_off);
        }
        self.finish_in_write(guard, meta).await?;
        Ok(value)
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn finish_in_write(
        &self,
        guard: super::edge::RefreshGuard<'_>,
        outcome: acp::Result<Option<crate::Result<CommittedMeta>>>,
    ) -> crate::Result<()> {
        let outcome = match outcome {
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
                Ok(())
            }
            Some(Ok((status, owner))) => {
                // A reload reads the newest committed state, so a later write
                // that published first is never overwritten; only when it
                // fails does the state this try committed stand in.
                if let Err(error) = self.nac.load().await {
                    tracing::warn!(%error, "NAC reload after a committed write failed");
                    self.nac.publish(status, owner);
                }
                self.refresh_edge().await;
                guard.refreshed();
                Ok(())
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
    pub(super) async fn in_write<T, F, Fut>(&self, op: F) -> crate::Result<Option<T>>
    where
        T: MaybeSend + 'static,
        F: NacWrite<Fut> + MaybeSendSync + 'static,
        Fut: Future<Output = crate::Result<T>> + MaybeSend + 'static,
    {
        self.in_write_and(op, |_| None).await
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) async fn in_write_and<T, F, Fut, News>(
        &self,
        _op: F,
        _news: News,
    ) -> crate::Result<Option<T>>
    where
        T: MaybeSend + 'static,
        F: NacWrite<Fut> + MaybeSendSync + 'static,
        News: NacNews<T> + MaybeSendSync + 'static,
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
        let status = self.nac.status().await;
        caller.served_while(status)?;
        if status == NacStatus::NotConfigured {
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

    /// Collection counterpart of [`Self::decide_relationship`], in the same
    /// refusal order (`defra.acp.nac_collection_scope.grants`): NAC set up,
    /// caller authority (collection owner or node admin), NAC on, an identity
    /// acting, a target given, the relation (`reader` only), a concrete named
    /// DID target (no `*` and no bare `did:key:` prefix, for grant and revoke
    /// alike), a non-empty collection name, and an existing collection
    /// (`collection_lookup` resolved in the same transaction). Putting the
    /// collection checks (and any lookup error) last ensures an unauthorized
    /// caller learns nothing about whether the collection exists. A
    /// collection whose definition cannot be read is still owned: its owner,
    /// recognised on the collection ID its indexes give, is authorized and
    /// hears the read error at the last step, as a node admin does, while
    /// every other caller is refused exactly as for a missing collection.
    ///
    /// Returns `(existed_or_found, object_id)` so the caller can emit the
    /// audit log only once the enclosing transaction commits.
    pub(super) async fn decide_collection_relationship(
        &self,
        caller: &NacCaller,
        request: &NacCollectionRelationshipRequest,
        collection_lookup: NacCollectionLookup,
    ) -> crate::Result<(bool, String)> {
        let status = self.nac.status().await;
        caller.served_while(status)?;
        if status == NacStatus::NotConfigured {
            return Err(Error::NotConfigured.into());
        }
        let change = request.change;
        // Go's order: NAC set up, the caller's authority, then NAC on. While
        // NAC is off the authority step answers yes for every caller
        // (`NodeACP::is_admin` returns true off, as `checkNodeAccess` returns
        // nil off in `internal/db/acp/check.go`), so an unauthorized caller
        // still hears `operation requires ACP, but ACP not available` next,
        // exactly as the node relationship call does.
        if status == NacStatus::Enabled {
            let is_node = caller.identity.is_some() && caller.identity == caller.node;
            let authorized = if is_node {
                true
            } else {
                let acting = caller.identity.clone().unwrap_or_else(Did::wildcard);
                if self.nac.is_admin(&acting).await.map_err(acp_error)? {
                    true
                } else if let Some(did) = caller.identity.as_ref() {
                    match &collection_lookup {
                        NacCollectionLookup::Found(object_id) => self
                            .nac
                            .is_collection_owner(object_id, did)
                            .await
                            .map_err(acp_error)?,
                        NacCollectionLookup::Missing => false,
                        // The definition is unreadable, but the collection ID
                        // its indexes give still names the owner relation, so
                        // the owner is recognised without the definition. Any
                        // other caller, and the owner too when the indexes name
                        // no single collection or cannot be read, is refused in
                        // the words a missing collection gets, so it learns
                        // nothing about whether the collection exists; the
                        // failure is traced, and the owner or an admin hears
                        // it at the last step.
                        NacCollectionLookup::Unreadable { error, object_id } => {
                            let owner = match object_id {
                                Ok(Some(object_id)) => self
                                    .nac
                                    .is_collection_owner(object_id, did)
                                    .await
                                    .map_err(acp_error)?,
                                Ok(None) | Err(_) => false,
                            };
                            if !owner {
                                tracing::warn!(
                                    target: "nac::audit",
                                    collection = %request.collection,
                                    %error,
                                    object_id_error = ?object_id.as_ref().err(),
                                    "collection definition unreadable; refusing a caller not verified as its owner"
                                );
                            }
                            owner
                        }
                    }
                } else {
                    false
                }
            };
            if !authorized {
                return Err(Error::NotAuthorized(change.permission()).into());
            }
        }
        if status != NacStatus::Enabled {
            return Err(Error::NotEnabled.into());
        }
        let _requestor = caller.identity.as_ref().ok_or(Error::RequiresIdentity)?;
        if matches!(request.target, NacTarget::Empty) {
            return Err(Error::TargetActorEmpty.into());
        }
        let NacCollectionRelation::Reader = request.relation.ok_or(Error::RelationNotInResource)?;
        let target = match &request.target {
            NacTarget::Actor(target) => collection_target(target).ok_or(Error::InvalidActor)?,
            _ => return Err(Error::InvalidActor.into()),
        };
        if request.collection.is_empty() {
            return Err(Error::CollectionNameEmpty.into());
        }
        let object_id = match collection_lookup {
            NacCollectionLookup::Found(object_id) => object_id,
            NacCollectionLookup::Missing => {
                return Err(Error::CollectionNotFound(request.collection.clone()).into())
            }
            NacCollectionLookup::Unreadable { error, .. } => return Err(error),
        };
        let existed_or_found = match change {
            NacChange::Add => self
                .nac
                .store_collection_reader_in_write(&object_id, target)
                .await
                .map(|added| !added)
                .map_err(|error| Error::acp("grant collection reader", error))?,
            NacChange::Remove => self
                .nac
                .delete_collection_reader_in_write(&object_id, target)
                .await
                .map_err(|error| Error::acp("revoke collection reader", error))?,
        };
        Ok((existed_or_found, object_id))
    }
}

fn acp_error<E>(error: E) -> Error
where
    E: std::fmt::Display,
{
    Error::Acp(error.to_string())
}

pub(super) trait NacWrite<Output>: Fn(Arc<NacManager>) -> Output {}

impl<Write, Output> NacWrite<Output> for Write where Write: Fn(Arc<NacManager>) -> Output + ?Sized {}

/// What the value a write commits says to listeners: whether node access
/// control went off, or `None` for no news.
pub(super) trait NacNews<Value>: Fn(&Value) -> Option<bool> {}

impl<News, Value> NacNews<Value> for News where News: Fn(&Value) -> Option<bool> + ?Sized {}

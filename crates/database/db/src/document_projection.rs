use std::sync::{Arc, Weak};

use async_trait::async_trait;
use datastore::NamespaceView;
use identity::Did;
use storage::corekv::{MaybeSendSync, OnCommit, Store};
use storage::namespace::Namespace;

/// Trusted context for projecting an authorized document mutation. The
/// provider is the node's configured document ACP, and the view belongs to
/// the same transaction as the mutation. Native ACP remains authoritative.
pub struct DocumentMutationContext<'a> {
    pub view: &'a NamespaceView,
    pub document_acp: &'a Arc<dyn acp::DocumentACP>,
    pub node_did: &'a Did,
    notifier: &'a dyn AccessChangeNotifier,
    nac: Option<&'a dyn crate::nac::NacManagerApi>,
    rules: &'a [acp::projection::Rule],
    projected: Option<(&'a str, &'a str)>,
    reconciling: bool,
}

fn unbound() -> storage::corekv::Error {
    storage::corekv::Error::Other("transaction-bound document authorization is unavailable".into())
}

impl DocumentMutationContext<'_> {
    pub async fn projected_actor_relationship(
        &self,
        policy: &str,
        resource: &str,
        doc: &str,
        relation: &str,
        target: &Did,
    ) -> crate::Result<bool> {
        let view = self.view.sibling(Namespace::Acpstore);
        if !self.document_acp.supports_transactions() {
            return Err(unbound().into());
        }
        let store = acp::zanzibar::store::TransactionZanzibarStore::new(view);
        acp::ZanzibarStore::has_relationship(
            &store,
            policy,
            resource,
            doc,
            relation,
            &acp::Subject::entity(target.clone()),
        )
        .await
        .map_err(|error| storage::corekv::Error::Other(error.to_string()).into())
    }

    pub async fn projected_owner(
        &self,
        policy_id: &str,
        resource: &str,
        doc_id: &str,
    ) -> crate::Result<Option<Did>> {
        let view = self.view.sibling(Namespace::Acpstore);
        let scoped = self
            .document_acp
            .bind_transaction(view)
            .ok_or_else(unbound)?;
        scoped
            .get_doc_owner(policy_id, resource, doc_id)
            .await
            .map_err(|error| storage::corekv::Error::Other(error.to_string()).into())
    }

    pub async fn change_projected_relationship(
        &self,
        collection: &str,
        doc_id: &str,
        relation: &str,
        target: acp::Subject,
        delete: bool,
    ) -> crate::Result<bool> {
        if !self.reconciling && self.projected != Some((collection, doc_id)) {
            return Err(storage::corekv::Error::ProjectionPermissionDenied.into());
        }
        let actor = match self.view.projection_actor() {
            Some(actor) => {
                Did::new(actor).map_err(|error| storage::corekv::Error::Other(error.to_string()))?
            }
            None => self.node_did.clone(),
        };
        let unavailable = || {
            storage::corekv::Error::Other(
                "transaction-bound node authorization is unavailable".into(),
            )
        };
        let permission = if delete {
            acp::NodePermission::DacRelationDelete
        } else {
            acp::NodePermission::DacRelationAdd
        };
        let granted = self
            .nac
            .ok_or_else(unavailable)?
            .decide_bound_in_txn(
                self.view.sibling(Namespace::Acpstore),
                &actor,
                &[permission],
                true,
            )
            .await
            .map_err(|error| storage::corekv::Error::Other(error.to_string()))?
            .ok_or_else(unavailable)?;
        if !granted.is_granted() {
            return Err(storage::corekv::Error::ProjectionPermissionDenied.into());
        }
        let collection_name = collection;
        let system = self.view.sibling(Namespace::Systemstore);
        let collection =
            crate::collection::loader::load_collection_from_systemstore(&system, collection)
                .await
                .map_err(|error| storage::corekv::Error::Other(error.to_string()))?
                .ok_or_else(|| {
                    storage::corekv::Error::Other("projection collection unavailable".into())
                })?;
        let binding =
            collection.schema().policy.as_ref().ok_or_else(|| {
                storage::corekv::Error::Other("projection policy unavailable".into())
            })?;
        if relation == "owner"
            || !acp::projection::in_scope(
                self.rules,
                collection_name,
                &binding.resource_name,
                relation,
                &target,
            )
        {
            return Err(storage::corekv::Error::ProjectionPermissionDenied.into());
        }
        let acp_view = self.view.sibling(Namespace::Acpstore);
        let policy_store = acp::zanzibar::store::TransactionZanzibarStore::new(acp_view.clone());
        let policy = acp::ZanzibarStore::get_policy(&policy_store, &binding.id)
            .await
            .map_err(|error| storage::corekv::Error::Other(error.to_string()))?
            .ok_or_else(|| storage::corekv::Error::Other("projection policy unavailable".into()))?;
        if policy
            .get_relation(&binding.resource_name, relation)
            .is_none()
        {
            return Err(storage::corekv::Error::ProjectionPermissionDenied.into());
        }
        if self.document_acp.supports_transactions() {
            // The relationships a logged node holds are a view of its
            // policies' relationship logs, written only by judging them: a
            // tuple written here would be erased by the next judgement.
            return Err(storage::corekv::Error::Other(format!(
                "a projected relationship cannot change {relation} on document {doc_id}: \
                 the node's relationships are a view of the relationship log of policy {}, \
                 which records only signed operations",
                binding.id
            ))
            .into());
        }
        let acp = self
            .document_acp
            .bind_transaction(acp_view)
            .ok_or_else(unbound)?;
        if !acp
            .is_doc_registered(&binding.id, &binding.resource_name, doc_id)
            .await
            .map_err(|error| storage::corekv::Error::Other(error.to_string()))?
        {
            return Err(storage::corekv::Error::ProjectionPermissionDenied.into());
        }
        let result = if delete {
            acp.delete_relationship(
                &actor,
                target,
                &binding.id,
                &binding.resource_name,
                doc_id,
                relation,
                &[],
            )
            .await
        } else {
            acp.add_relationship(
                &actor,
                target,
                &binding.id,
                &binding.resource_name,
                doc_id,
                relation,
                &[],
            )
            .await
        };
        result.map_err(|error| storage::corekv::Error::Other(error.to_string()).into())
    }
    /// Stage a source edge as the actor that caused this projection. Startup,
    /// replication and any other actorless operation cannot mint or revoke
    /// a source. Native NAC and the document share the same transaction.
    /// An exactly present add or exactly absent delete changes nothing and
    /// returns false without the actor's authority; the read that found it
    /// unchanged is validated at commit. A changing edge needs the actor's own
    /// authority and never the node's.
    pub async fn change_source_permission(
        &self,
        permission: acp::NodePermission,
        parent_source: Option<&str>,
        subject_kind: &str,
        subject: &str,
        delete: bool,
    ) -> crate::Result<bool> {
        let actor = self
            .view
            .projection_actor()
            .ok_or(storage::corekv::Error::ProjectionPermissionDenied)?;
        let actor =
            Did::new(actor).map_err(|error| storage::corekv::Error::Other(error.to_string()))?;
        let unavailable = || {
            storage::corekv::Error::Other(
                "transaction-bound node authorization is unavailable".into(),
            )
        };
        let nac = self.nac.ok_or_else(unavailable)?;
        let change = crate::nac::SourcePermissionChange {
            permission,
            parent_source,
            subject_kind,
            subject,
            delete,
        };
        let unchanged = nac
            .source_permission_matches_in_txn(self.view.sibling(Namespace::Acpstore), &change)
            .await?
            .ok_or_else(unavailable)?;
        if unchanged {
            return Ok(false);
        }
        match nac
            .change_source_permission_in_txn(
                self.view.sibling(Namespace::Acpstore),
                &actor,
                &change,
            )
            .await
        {
            Ok(changed) => changed.ok_or_else(|| unavailable().into()),
            Err(crate::Error::Nac(crate::nac::Error::PermissionDenied)) => {
                Err(storage::corekv::Error::ProjectionPermissionDenied.into())
            }
            Err(error) => Err(error),
        }
    }

    /// Queue the ordinary document invalidation for a changed ACP relation.
    /// A transaction that aborts discards this callback with the relation.
    pub async fn notify_access_changed(&self, collection: &str, doc_id: &str) -> crate::Result<()> {
        self.notifier.stage(self.view, collection, doc_id).await
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
trait AccessChangeNotifier: MaybeSendSync {
    async fn stage(
        &self,
        view: &NamespaceView,
        collection: &str,
        doc_id: &str,
    ) -> crate::Result<()>;
}

struct DatabaseAccessNotifier<S>
where
    S: Store + 'static,
{
    database: Weak<crate::database::DB<S>>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<S> AccessChangeNotifier for DatabaseAccessNotifier<S>
where
    S: Store + 'static,
{
    async fn stage(
        &self,
        view: &NamespaceView,
        collection: &str,
        doc_id: &str,
    ) -> crate::Result<()> {
        let system = view.sibling(Namespace::Systemstore);
        let collection =
            crate::collection::loader::load_collection_from_systemstore(&system, collection)
                .await?
                .ok_or_else(|| {
                    storage::corekv::Error::Other("missing access-change collection".into())
                })?;
        let collection_id = collection.collection_id().to_owned();
        let doc_id = doc_id.to_owned();
        let database = self.database.clone();
        view.on_commit(OnCommit::Async(Box::new(move || {
            Box::pin(async move {
                let Some(database) = database.upgrade() else {
                    return;
                };
                let Some(bus) = database.event_bus() else {
                    return;
                };
                match crate::block::reader::read_latest_composite_block(&database, &doc_id).await {
                    Ok(result) => bus.publish(events::Message::update(events::Update::new(
                        doc_id,
                        result.cid,
                        collection_id,
                        result.block,
                        false,
                        false,
                    ))),
                    Err(error) => tracing::warn!(
                        doc_id,
                        error = %error,
                        "failed to publish document update after ACP change"
                    ),
                }
            })
        })))
        .await
        .map_err(crate::Error::from)
    }
}

/// A trusted host projection inside an authorized document's transaction.
/// Stage effects through the context's view, validate deciding reads, and use
/// native authorization for ACP changes. Propagate failure to abort the
/// attempt or roll back the statement with its staged projection.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait DocumentMutationProjector: MaybeSendSync {
    /// The read access a signed genesis of `collection` grants, if the host
    /// opts the collection in. On a local provider only an opted-in
    /// collection's replicas are registered on the receiving node, under
    /// their genesis signer; others stay unregistered there.
    fn genesis_read_access(
        &self,
        _collection: &str,
        _policy: &str,
        _resource: &str,
    ) -> Option<datastore::multistore::GenesisReadAccess> {
        None
    }

    fn projection_rules(&self) -> &[acp::projection::Rule] {
        &[]
    }
    async fn reconcile(&self, context: &DocumentMutationContext<'_>) -> crate::Result<()>;
    async fn project_related(
        &self,
        _context: &DocumentMutationContext<'_>,
        _collection: &str,
        _doc_id: &str,
    ) -> crate::Result<()> {
        Ok(())
    }
    /// The host changed a source edge using the same transaction; no document
    /// writer or transport can manufacture this notification.
    async fn source_changed(&self, _context: &DocumentMutationContext<'_>) -> crate::Result<()> {
        Ok(())
    }
    async fn project(
        &self,
        context: &DocumentMutationContext<'_>,
        collection: &str,
        doc_id: &str,
    ) -> crate::Result<()>;
}

pub(crate) struct BoundProjection {
    pub(crate) projector: Arc<dyn DocumentMutationProjector>,
    pub(crate) document_acp: Arc<dyn acp::DocumentACP>,
    pub(crate) node_did: Did,
    notifier: Box<dyn AccessChangeNotifier>,
    nac: Option<Arc<dyn crate::nac::NacManagerApi>>,
}

impl BoundProjection {
    pub(crate) fn new<S>(
        projector: Arc<dyn DocumentMutationProjector>,
        document_acp: Arc<dyn acp::DocumentACP>,
        node_did: Did,
        database: Weak<crate::database::DB<S>>,
    ) -> Self
    where
        S: Store + 'static,
    {
        let nac = database.upgrade().and_then(|db| db.nac_manager());
        Self {
            projector,
            document_acp,
            node_did,
            notifier: Box::new(DatabaseAccessNotifier { database }),
            nac,
        }
    }

    fn genesis_read_access(
        &self,
        collection: &str,
        policy: &str,
        resource: &str,
    ) -> Option<datastore::multistore::GenesisReadAccess> {
        self.projector
            .genesis_read_access(collection, policy, resource)
    }

    async fn source_changed(&self, view: &NamespaceView) -> crate::Result<()> {
        self.projector
            .source_changed(&DocumentMutationContext {
                view,
                document_acp: &self.document_acp,
                node_did: &self.node_did,
                notifier: self.notifier.as_ref(),
                nac: self.nac.as_deref(),
                rules: self.projector.projection_rules(),
                projected: None,
                reconciling: false,
            })
            .await
    }

    pub(crate) async fn reconcile(&self, view: &NamespaceView) -> crate::Result<()> {
        self.projector
            .reconcile(&DocumentMutationContext {
                view,
                document_acp: &self.document_acp,
                node_did: &self.node_did,
                notifier: self.notifier.as_ref(),
                nac: self.nac.as_deref(),
                rules: self.projector.projection_rules(),
                projected: None,
                reconciling: true,
            })
            .await
    }

    async fn project(
        &self,
        view: &NamespaceView,
        collection: &str,
        doc_id: &str,
    ) -> crate::Result<()> {
        self.projector
            .project(
                &DocumentMutationContext {
                    view,
                    document_acp: &self.document_acp,
                    node_did: &self.node_did,
                    notifier: self.notifier.as_ref(),
                    nac: self.nac.as_deref(),
                    rules: self.projector.projection_rules(),
                    projected: Some((collection, doc_id)),
                    reconciling: false,
                },
                collection,
                doc_id,
            )
            .await?;
        self.projector
            .project_related(
                &DocumentMutationContext {
                    view,
                    document_acp: &self.document_acp,
                    node_did: &self.node_did,
                    notifier: self.notifier.as_ref(),
                    nac: self.nac.as_deref(),
                    rules: self.projector.projection_rules(),
                    projected: Some((collection, doc_id)),
                    reconciling: true,
                },
                collection,
                doc_id,
            )
            .await
    }
}

fn bound(view: &NamespaceView) -> crate::Result<Option<&BoundProjection>> {
    match view.owner_context() {
        None => Ok(None),
        Some(owner) => (owner as &dyn std::any::Any)
            .downcast_ref::<BoundProjection>()
            .map(Some)
            .ok_or(crate::Error::ForeignProjectionOwner),
    }
}

pub(crate) fn genesis_read_access(
    view: &NamespaceView,
    collection: &str,
    policy: &str,
    resource: &str,
) -> crate::Result<Option<datastore::multistore::GenesisReadAccess>> {
    Ok(bound(view)?
        .and_then(|projector| projector.genesis_read_access(collection, policy, resource)))
}

/// Whether this transaction has an owner context to dispatch or refuse.
pub fn has_document_projector(view: &NamespaceView) -> bool {
    view.owner_context().is_some()
}

/// Run the database's document projector inside this view's transaction.
pub async fn project_document(
    view: &NamespaceView,
    collection: &str,
    doc_id: &str,
) -> crate::Result<()> {
    if let Some(projector) = bound(view)? {
        projector.project(view, collection, doc_id).await?;
    }
    Ok(())
}

/// Reconcile trusted host sources inside this view's transaction.
pub async fn project_host_source_change(view: &NamespaceView) -> crate::Result<()> {
    if let Some(projector) = bound(view)? {
        projector.source_changed(view).await?;
    }
    Ok(())
}

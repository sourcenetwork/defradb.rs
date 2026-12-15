//! Document ACP trait (matches Go acp/dac/dac.go)
//!
//! This trait defines the interface for document-level access control.

use async_trait::async_trait;
use identity::Did;
use storage::corekv::MaybeSendSync;
use zanzibar::types::Subject;

use crate::error::{Error, Result};
use crate::identity::Identity;
use crate::permission::DocumentPermission;
use crate::DerivedRelationship;

/// One relationship stored on a document: its relation and its subject, as
/// a DID, `*`, or `resource:object#relation`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DocumentRelationship {
    pub relation: String,
    pub subject: String,
}

#[derive(Clone, Copy)]
pub struct ActorRelationshipObservation<'a> {
    pub requester: &'a Did,
    pub target: &'a Did,
    pub policy: &'a str,
    pub resource: &'a str,
    pub document: &'a str,
    pub relation: &'a str,
}

/// Document ACP interface (matches Go acp/dac/dac.go)
///
/// This trait provides document-level access control operations:
/// - Registration: Documents are registered with an owner when created with identity
/// - Access checks: Verify if an identity has permission to perform an operation
/// - Relationship management: Add/remove actor relationships for sharing
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait DocumentACP: MaybeSendSync {
    /// Manage a document relation as the actual native NAC administrator.
    /// Implementations must evaluate active NAC and perform DAC writes through
    /// this same view. This is unavailable for unbound providers.
    async fn change_node_admin_relationship(
        &self,
        _view: datastore::NamespaceView,
        _actor: &Did,
        _target: Subject,
        _policy_id: &str,
        _resource: &str,
        _doc_id: &str,
        _relation: &str,
        _delete: bool,
    ) -> Result<bool> {
        Err(Error::UnsupportedAdministrativeRelationship)
    }

    /// Whether local reads and writes must share the authorized transaction.
    fn supports_transactions(&self) -> bool {
        false
    }

    /// Bind local authorization and registration to the same transaction as its rows.
    /// A provider that cannot join a transaction returns None.
    fn bind_transaction(
        &self,
        _view: datastore::NamespaceView,
    ) -> Option<std::sync::Arc<dyn DocumentACP>> {
        None
    }

    /// Bind local authorization to a transaction snapshot for a read that
    /// decides nothing the transaction writes. Such reads never validate.
    fn bind_read_transaction(
        &self,
        view: datastore::NamespaceView,
    ) -> Option<std::sync::Arc<dyn DocumentACP>> {
        self.bind_transaction(view)
    }

    /// Give one object to `new_owner` as `actor`, its owner: the provider
    /// names `new_owner` as the owner, and `actor` keeps nothing by
    /// ownership; every other relationship on the object stays. A provider
    /// that joins the transaction makes the change in it. An
    /// actor that does not own the object is refused with
    /// [`Error::NotOwner`]. The default takes none.
    async fn transfer_doc_object(
        &self,
        actor: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        new_owner: &Did,
    ) -> Result<()> {
        let _ = (actor, policy_id, resource_name, doc_id, new_owner);
        Err(Error::UnsupportedTransfer)
    }

    /// Register a document with creator as owner.
    ///
    /// This is called when a document is created with an identity.
    /// The identity becomes the owner of the document.
    ///
    /// # Arguments
    /// * `identity` - The DID of the document creator (becomes owner)
    /// * `policy_id` - The policy ID from the collection
    /// * `resource_name` - The resource name from the policy
    /// * `doc_id` - The document ID being registered
    /// * `relationships` - What the document carries through its
    ///   `@policy(relation:)` fields ([`DerivedRelationship`]), stored with
    ///   the owner by a provider that keeps them
    async fn register_doc_object(
        &self,
        identity: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relationships: &[DerivedRelationship],
    ) -> Result<()>;

    /// Register an ACP object with creator as owner.
    ///
    /// Documents use `id = docID`; branchable collections use
    /// `id = collectionID` to gate their collection-level commit DAG.
    async fn register_object(
        &self,
        identity: &Did,
        policy_id: &str,
        resource_name: &str,
        object_id: &str,
    ) -> Result<()> {
        self.register_doc_object(identity, policy_id, resource_name, object_id, &[])
            .await
    }

    /// Check if document/object is registered with ACP.
    ///
    /// Documents created without identity may be unregistered; public access is backend-specific.
    /// Documents created with identity are registered.
    async fn is_doc_registered(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool>;

    /// Get the current owner of a registered document, if available.
    ///
    /// This is used by replication paths that need to preserve the document's
    /// owner identity when replaying previously-created blocks.
    async fn get_doc_owner(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<Option<Did>> {
        let _ = (policy_id, resource_name, doc_id);
        Ok(None)
    }

    /// Check if identity has permission on document.
    ///
    /// # Access Rules
    /// 1. If document is unregistered -> apply the backend's public-access rule
    /// 2. If identity is Anonymous -> deny (anonymous cannot access registered docs)
    /// 3. If identity is owner -> allow all
    /// 4. Check if identity has specific relation granting permission
    ///
    /// # Arguments
    /// * `identity` - The identity of the requester (Anonymous or Authenticated)
    /// * `permission` - The permission being requested
    /// * `policy_id` - The policy ID from the collection
    /// * `resource_name` - The resource name from the policy
    /// * `doc_id` - The document ID being accessed
    async fn check_doc_access(
        &self,
        identity: &Identity,
        permission: DocumentPermission,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool>;

    /// Evaluate a named permission for an explicit actor. Backends that cannot
    /// evaluate named permissions must fail rather than infer a grant.
    async fn check_named_permission(
        &self,
        _subject: &Did,
        _permission: &str,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> Result<bool> {
        Err(Error::UnsupportedNamedPermission)
    }

    /// Every relationship stored on one document, for its owner or for a
    /// requester holding a relation that manages some relation on that
    /// resource. Refusal is [`Error::NotManager`]; backends that cannot list
    /// fail with [`Error::UnsupportedRelationshipListing`].
    async fn list_relationships(
        &self,
        _requestor: &Did,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> Result<Vec<DocumentRelationship>> {
        Err(Error::UnsupportedRelationshipListing)
    }

    async fn observe_actor_relationship(
        &self,
        _observation: ActorRelationshipObservation<'_>,
    ) -> Result<bool> {
        Err(Error::UnsupportedRelationshipListing)
    }

    /// Add actor relationship (sharing).
    ///
    /// The requestor must be the document owner or have a managing relation
    /// that grants them authority to add the requested relation.
    ///
    /// # Arguments
    /// * `requestor` - The DID making the request (must be owner or manager)
    /// * `target` - The DID to grant the relation to
    /// * `policy_id` - The policy ID from the collection schema
    /// * `collection_id` - The collection ID (used as resource identifier)
    /// * `doc_id` - The document ID
    /// * `relation` - The relation to grant (e.g., "reader", "updater")
    /// * `managing_relations` - Relations that can manage `relation` (from policy)
    ///
    /// # Returns
    /// * `Ok(true)` - Relationship was added
    /// * `Ok(false)` - Relationship already exists
    async fn add_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> Result<bool>;

    /// Add a relationship whose target may be any [`Subject`] — an actor DID,
    /// the all-actors wildcard, a cross-object edge, or a userset — subject to
    /// the policy's declared relation `types:`.
    ///
    /// The default implementation supports only actor subjects (a DID or `*`),
    /// delegating to [`add_actor_relationship`](Self::add_actor_relationship),
    /// and rejects anything a bare-DID backend cannot represent with
    /// [`Error::UnsupportedSubject`]. Backends that model the full subject
    /// language (the Zanzibar backend) override this to store cross-object and
    /// userset edges, validating the subject against the policy first.
    async fn add_relationship(
        &self,
        requestor: &Did,
        target: Subject,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> Result<bool> {
        let actor = match target {
            Subject::Entity(did) => did,
            Subject::Wildcard => Did::wildcard(),
            other => return Err(Error::UnsupportedSubject(other.to_string())),
        };
        self.add_actor_relationship(
            requestor,
            &actor,
            policy_id,
            collection_id,
            doc_id,
            relation,
            managing_relations,
        )
        .await
    }

    /// Remove actor relationship.
    ///
    /// The requestor must be the document owner or have a managing relation
    /// that grants them authority to remove the requested relation.
    ///
    /// # Arguments
    /// * `requestor` - The DID making the request (must be owner or manager)
    /// * `target` - The DID to remove the relation from
    /// * `policy_id` - The policy ID from the collection schema
    /// * `collection_id` - The collection ID
    /// * `doc_id` - The document ID
    /// * `relation` - The relation to remove
    /// * `managing_relations` - Relations that can manage `relation` (from policy)
    ///
    /// # Returns
    /// * `Ok(true)` - Relationship was removed
    /// * `Ok(false)` - Relationship didn't exist
    async fn delete_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> Result<bool>;

    /// Remove a relationship whose target may be any [`Subject`] — an actor DID,
    /// the all-actors wildcard, a cross-object edge, or a userset.
    ///
    /// This is the revoke mirror of [`add_relationship`](Self::add_relationship):
    /// an edge that can be granted through a structured subject must also be
    /// removable through one, so a cross-object edge can be revoked rather than
    /// leaking access forever.
    ///
    /// The default implementation supports only actor subjects (a DID or `*`),
    /// delegating to [`delete_actor_relationship`](Self::delete_actor_relationship),
    /// and rejects anything a bare-DID backend cannot represent with
    /// [`Error::UnsupportedSubject`]. Backends that model the full subject
    /// language (the Zanzibar backend) override this to remove cross-object and
    /// userset edges.
    async fn delete_relationship(
        &self,
        requestor: &Did,
        target: Subject,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> Result<bool> {
        let actor = match target {
            Subject::Entity(did) => did,
            Subject::Wildcard => Did::wildcard(),
            other => return Err(Error::UnsupportedSubject(other.to_string())),
        };
        self.delete_actor_relationship(
            requestor,
            &actor,
            policy_id,
            collection_id,
            doc_id,
            relation,
            managing_relations,
        )
        .await
    }

    /// Decide a relationship change without making it: the checks
    /// [`Self::add_relationship`] or, with `delete`, [`Self::delete_relationship`]
    /// run, in the same order and with the same refusals. Whether the change
    /// would change anything: an add of a relationship not held, a delete of
    /// one held. For a node whose relationships are a view of a log, which
    /// records the change as an operation instead of writing it.
    #[allow(clippy::too_many_arguments)]
    async fn decide_relationship_change(
        &self,
        _requestor: &Did,
        _target: Subject,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
        _relation: &str,
        _delete: bool,
    ) -> Result<bool> {
        Err(Error::UnsupportedRelationshipDecision)
    }

    /// Remove provider-local registration state for a document: its owner
    /// and every relationship on it.
    ///
    /// A delete calls this only on a provider that reads a missing object as
    /// denied ([`Self::unregistered_documents_are_public`] false): elsewhere
    /// the object keeps deciding who reads the history the node retains, and
    /// is removed only when a purge removes that history.
    ///
    /// Providers backed by shared authorization state may keep the object
    /// registered after a local document tombstone: a replica's delete can be
    /// rejected elsewhere, and removing shared grants early would affect
    /// documents that remain live there. Global object archival is a separate
    /// lifecycle operation for those providers.
    ///
    /// # Arguments
    /// * `policy_id` - The policy ID from the collection
    /// * `resource_name` - The resource name from the policy
    /// * `doc_id` - The document ID being unregistered
    async fn unregister_doc_object(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<()>;
}

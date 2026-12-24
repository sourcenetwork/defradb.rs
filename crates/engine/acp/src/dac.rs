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

/// Document ACP interface: reads only. Who owns a document and who holds
/// what on it are what the policy's relationship log says; the log is
/// written by recording operations (`db`'s relationship client and create
/// path), never through this trait.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait DocumentACP: MaybeSendSync {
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

    /// Check if document/object is registered with ACP.
    ///
    /// An object is registered once some create in its policy's log names it.
    async fn is_doc_registered(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool>;

    /// Whether every object of `policy_id` is registered once the node knows
    /// it, as under a relationship log: an unregistered object is then one
    /// the node does not know yet, which nobody reads, not a public one.
    async fn logs_objects(&self, _policy_id: &str) -> Result<bool> {
        Ok(false)
    }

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

    /// Decide a relationship change before its operation is recorded in the
    /// log, in Go's order and with Go's refusals: the `owner` relation, the
    /// requestor's authority over the relation, the subject against the
    /// relation's types for an add. Whether the change would change
    /// anything: an add of a relationship not held, a delete of one held.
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
}

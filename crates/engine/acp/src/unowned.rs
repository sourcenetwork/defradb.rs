//! Documents whose signed first block states that they have no owner.
//!
//! A node whose provider is Vera cannot tell, from the provider alone, a
//! document that was added without an identity from one whose creator's
//! registration has not reached the provider yet: both are absent there. The
//! document's first block tells them apart (`defra_core::Block::no_owner`),
//! and the transaction that stores that block, the create's or the merge's,
//! records the statement here. Every later decision reads the record:
//! absent with the record is public, absent without it waits for a
//! registration ([`crate::DocumentRegistration`]).
//!
//! A document that has no owner cannot be given one later, so its record
//! stays, except when a `@dagless` document is deleted: nothing of it remains,
//! and the same content created again is another document.

use datastore::{NamespaceView, WeakNamespaceView};

use crate::error::{Error, Result};

/// Start of every no-owner key in the ACP namespace.
pub(crate) const UNOWNED_PREFIX: &[u8] = b"/acp-unowned/";

/// The key of one document's no-owner record. Each part is preceded by its
/// length, so no two (policy, resource, document) triples share a key.
pub fn unowned_key(policy_id: &str, resource_name: &str, doc_id: &str) -> Vec<u8> {
    let mut key = Vec::with_capacity(
        UNOWNED_PREFIX.len() + 24 + policy_id.len() + resource_name.len() + doc_id.len(),
    );
    key.extend_from_slice(UNOWNED_PREFIX);
    for part in [policy_id, resource_name, doc_id] {
        key.extend_from_slice(&(part.len() as u64).to_be_bytes());
        key.extend_from_slice(part.as_bytes());
    }
    key
}

/// No-owner records as one transaction sees them: its own writes over its
/// snapshot. The handle does not keep the transaction in use.
#[derive(Clone)]
pub struct UnownedDocuments {
    view: WeakNamespaceView,
}

impl UnownedDocuments {
    /// `view` is the transaction's ACP namespace.
    pub fn new(view: &NamespaceView) -> Self {
        Self {
            view: view.downgrade(),
        }
    }

    pub(crate) fn sharing(view: WeakNamespaceView) -> Self {
        Self { view }
    }

    /// Record, in this transaction, that the document it stores the first
    /// block of has no owner.
    pub async fn record(&self, policy_id: &str, resource_name: &str, doc_id: &str) -> Result<()> {
        self.view
            .upgrade()
            .ok_or_else(|| Error::Storage("the transaction is no longer active".into()))?
            .set(&unowned_key(policy_id, resource_name, doc_id), &[1])
            .await
            .map_err(|error| Error::Storage(error.to_string()))
    }

    /// Remove, in this transaction, the record of a document it deletes with
    /// everything the node held of it.
    pub async fn forget(&self, policy_id: &str, resource_name: &str, doc_id: &str) -> Result<()> {
        self.view
            .upgrade()
            .ok_or_else(|| Error::Storage("the transaction is no longer active".into()))?
            .delete(&unowned_key(policy_id, resource_name, doc_id))
            .await
            .map_err(|error| Error::Storage(error.to_string()))
    }

    /// Whether the document is recorded as having no owner. A transaction
    /// that is no longer active sees none.
    pub async fn contains(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        let Some(view) = self.view.upgrade() else {
            return Ok(false);
        };
        view.has(&unowned_key(policy_id, resource_name, doc_id))
            .await
            .map_err(|error| Error::Storage(error.to_string()))
    }
}

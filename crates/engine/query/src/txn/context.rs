//! Transaction context trait.

use acp::DocumentACP;
use acp::DocumentPermission;
use acp::Identity;
use defra_core::RequestContext;
use std::sync::Arc;
use storage::corekv::MaybeSendSync;

use crate::fetcher::CollectionProvider;
use crate::fetcher::DocFetcher;
use crate::mutator::DocMutator;

/// Whether `identity` holds `permission` on a document.
pub async fn check_doc_access(
    acp: &dyn DocumentACP,
    identity: &Identity,
    permission: DocumentPermission,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
) -> crate::Result<bool> {
    acp.check_doc_access(identity, permission, policy_id, resource_name, doc_id)
        .await
        .map_err(crate::error::QueryError::from_acp)
}

/// [`check_doc_read_access_as`] in [`RequestContext::ambient`].
pub async fn check_doc_read_access(
    acp: &dyn DocumentACP,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    collection_id: &str,
    is_branchable: bool,
    doc_id: &str,
) -> crate::error::Result<bool> {
    check_doc_read_access_as(
        &RequestContext::ambient(),
        acp,
        identity,
        policy_id,
        resource_name,
        collection_id,
        is_branchable,
        doc_id,
    )
    .await
}

/// Read access for a document, or for its commit history, for the request
/// `context` serves: an authenticated reader whose node access grants it
/// `bypass-dac` reads every document.
#[allow(clippy::too_many_arguments)]
pub async fn check_doc_read_access_as(
    context: &RequestContext,
    acp: &dyn DocumentACP,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    collection_id: &str,
    is_branchable: bool,
    doc_id: &str,
) -> crate::error::Result<bool> {
    if identity.is_authenticated() && context.dac_bypass() {
        return Ok(true);
    }
    let checker = acp::DirectChecker { acp, identity };
    acp::read_access::check_doc_read_access(
        &checker,
        policy_id,
        resource_name,
        collection_id,
        is_branchable,
        doc_id,
    )
    .await
    .map_err(crate::error::QueryError::from_acp)
}

/// Transaction context that provides storage access within a transaction.
///
/// This is implemented by the database layer to provide transaction-scoped
/// document fetching and mutation. A context is one request's view of a
/// transaction on the worker that owns it ([`TxnTurn::context`](super::TxnTurn::context)):
/// the handles it gives out share the transaction for that request and are
/// dropped before the request ends.
pub trait TransactionContext: MaybeSendSync {
    /// Get the transaction ID.
    fn id(&self) -> &str;

    /// Check if this is a read-only transaction.
    fn is_readonly(&self) -> bool;

    /// Register work which runs only after this transaction commits.
    fn on_commit(&self, _callback: storage::corekv::OnCommit) -> crate::error::Result<()> {
        Err(crate::error::QueryError::execution(
            "transaction callbacks are unavailable",
        ))
    }

    /// Get a document fetcher scoped to this transaction.
    fn doc_fetcher(&self) -> Arc<dyn DocFetcher>;

    /// Get a document mutator scoped to this transaction.
    ///
    /// Returns `None` if this is a read-only transaction or if mutators
    /// are not supported by this context implementation.
    ///
    /// The mutator shares the same underlying transaction as the fetcher,
    /// so all read and write operations are within the same transaction context.
    fn doc_mutator(&self) -> Option<Arc<dyn DocMutator>> {
        None
    }

    /// Get a collection provider scoped to this transaction.
    ///
    /// Returns `None` by default. Implementations that support transaction-scoped
    /// schema resolution should override this to return a provider that reads
    /// from the transaction's uncommitted state (falling back to the process-wide cache).
    fn collection_provider(&self) -> Option<Arc<dyn CollectionProvider>> {
        None
    }

    /// Check if the transaction is still active (not yet committed or rolled back).
    ///
    /// Returns `true` if the transaction can still be used for queries.
    /// Returns `false` if the transaction has been consumed via commit/discard.
    ///
    /// # Implementation Note
    ///
    /// Concrete implementations SHOULD override this method if they track
    /// consumption state. The default returns `true`, which is appropriate
    /// for implementations that don't track state or where checking state
    /// synchronously isn't feasible (e.g., when state is behind an async mutex).
    fn is_active(&self) -> bool {
        true
    }
}

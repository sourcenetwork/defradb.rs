//! Transaction context trait.

use acp::error::Result as AcpResult;
use acp::DocumentACP;
use acp::DocumentPermission;
use acp::DocumentRegistration;
use acp::Identity;
use defra_core::RequestContext;
use identity::Did;
use std::sync::Arc;
use storage::corekv::MaybeSendSync;

use crate::fetcher::CollectionProvider;
use crate::fetcher::DocFetcher;
use crate::mutator::DocMutator;

/// A transaction's view of the registrations its creates owe an external ACP
/// provider (see [`acp::pending`]). The owed records are the transaction's own
/// writes, so its statement savepoints and its rollback cover them and nothing
/// is copied here: a lookup is one point read through the transaction, and the
/// post-commit hooks that settle the records stay attached to the transaction
/// that owns the document writes. Remote ACP updates are not atomic with
/// storage; the records only keep each owed document readable by its creator
/// alone until the provider confirms.
///
/// The same view shows the relationship deletes the transaction has staged
/// for the provider (see [`acp::outbox`]): whoever one of them names is
/// denied through this transaction from the statement that staged it, before
/// its commit. An add it has staged grants nothing.
#[derive(Clone, Default)]
pub struct AcpRegistrationProjection {
    pending: Option<acp::PendingRegistrations>,
    denials: Option<acp::OwedDenials>,
}

/// Whether the archive owed on a document spares this read: only the actor
/// that staged it is spared, in `acp`'s spelling of it, and only for the
/// document's commit history. A hidden registration overrides that exception.
async fn spared_by_owed_archive(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
    for_commit_history: bool,
) -> AcpResult<bool> {
    let (Some(projection), Some(reader), true) = (projection, identity.did(), for_commit_history)
    else {
        return Ok(false);
    };
    if matches!(
        owed_reader(acp, Some(projection), policy_id, resource_name, doc_id).await?,
        Some(None)
    ) {
        return Ok(false);
    }
    let actor = projection
        .archive_actor(policy_id, resource_name, doc_id)
        .await?;
    Ok(actor.is_some_and(|actor| acp.canonical_actor(&actor) == acp.canonical_actor(reader)))
}

impl AcpRegistrationProjection {
    /// Read owed registrations through the transaction behind `pending`.
    pub fn new(pending: acp::PendingRegistrations) -> Self {
        Self {
            pending: Some(pending),
            denials: None,
        }
    }

    /// Deny whoever a relationship delete owed through `denials`'
    /// transaction names.
    #[must_use]
    pub fn with_owed_denials(mut self, denials: acp::OwedDenials) -> Self {
        self.denials = Some(denials);
        self
    }

    /// The denial the relationship deletes this transaction sees unsettled,
    /// its own included, put on `identity` on one object, compared in
    /// `acp`'s spelling of it.
    pub async fn owed_denial(
        &self,
        acp: &dyn DocumentACP,
        identity: &Identity,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> crate::Result<acp::OwedDenial> {
        self.owed_denial_acp(acp, identity, policy_id, resource_name, doc_id)
            .await
            .map_err(crate::error::QueryError::from)
    }

    pub(super) async fn owed_denial_acp(
        &self,
        acp: &dyn DocumentACP,
        identity: &Identity,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> AcpResult<acp::OwedDenial> {
        match &self.denials {
            Some(denials) => {
                denials
                    .on(acp, identity, policy_id, resource_name, doc_id)
                    .await
            }
            None => Ok(acp::OwedDenial::None),
        }
    }

    /// A projection with no transaction behind it: nothing is owed through it.
    pub fn detached() -> Self {
        Self::default()
    }

    /// A detached projection to share. It is not `Sync` in the single-threaded
    /// browser build, where nothing shares it across threads.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn detached_shared() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::detached())
    }

    /// The registration owed for a document, as this transaction sees it.
    pub async fn owed_registration(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> crate::Result<Option<acp::PendingRegistration>> {
        Ok(self
            .owed_registration_acp(policy_id, resource_name, doc_id)
            .await?)
    }

    async fn owed_registration_acp(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> AcpResult<Option<acp::PendingRegistration>> {
        let Some(pending) = &self.pending else {
            return Ok(None);
        };
        pending.get(policy_id, resource_name, doc_id).await
    }

    /// The creator a registration is owed to, as this transaction sees it.
    pub async fn owed_creator(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> crate::Result<Option<Did>> {
        self.owed_creator_acp(policy_id, resource_name, doc_id)
            .await
            .map_err(crate::error::QueryError::from)
    }

    pub(super) async fn owed_creator_acp(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> AcpResult<Option<Did>> {
        Ok(self
            .owed_registration_acp(policy_id, resource_name, doc_id)
            .await?
            .map(|owed| owed.creator))
    }

    /// Whether this transaction sees a record that the document has no
    /// owner.
    pub(crate) async fn states_no_owner(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> AcpResult<bool> {
        match &self.pending {
            Some(pending) => {
                pending
                    .unowned()
                    .contains(policy_id, resource_name, doc_id)
                    .await
            }
            None => Ok(false),
        }
    }

    /// The actor that staged an archive owed on one object, if it is still
    /// unsettled.
    pub(crate) async fn archive_actor(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> AcpResult<Option<Did>> {
        let Some(denials) = &self.denials else {
            return Ok(None);
        };
        denials
            .archive_actor(policy_id, resource_name, doc_id)
            .await
            .map_err(|error| acp::Error::Storage(error.to_string()))
    }
}

/// Only an external provider is owed registrations; a transactional one
/// registers inside the create's transaction, so nothing is read for it.
async fn owed_creator(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
) -> AcpResult<Option<Did>> {
    match projection {
        Some(projection) if !acp.supports_transactions() => {
            projection
                .owed_creator_acp(policy_id, resource_name, doc_id)
                .await
        }
        _ => Ok(None),
    }
}

/// Who may access a document whose registration is owed: `Some(None)` when
/// nobody may ([`acp::PendingRegistration::hidden`]); `Some(Some(creator))`
/// while it waits; `None` when nothing is owed.
async fn owed_reader(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
) -> AcpResult<Option<Option<Did>>> {
    match projection {
        Some(projection) if !acp.supports_transactions() => Ok(projection
            .owed_registration_acp(policy_id, resource_name, doc_id)
            .await?
            .map(|owed| (!owed.hidden()).then_some(owed.creator))),
        _ => Ok(None),
    }
}

/// Whether `identity` is the reader [`owed_reader`] names.
fn is_owed_reader(identity: &Identity, reader: Option<Did>) -> bool {
    reader.is_some_and(|creator| is_creator(identity, &creator))
}

/// What the relationship deletes a transaction sees unsettled say about
/// `identity`. Only an external provider is owed changes.
async fn owed_denial(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
) -> AcpResult<acp::OwedDenial> {
    match projection {
        Some(projection) if !acp.supports_transactions() => {
            projection
                .owed_denial_acp(acp, identity, policy_id, resource_name, doc_id)
                .await
        }
        _ => Ok(acp::OwedDenial::None),
    }
}

/// What an archive owed on a document, or a transfer owed away from
/// `identity`, decides for it before anything else about the document is
/// asked: `Some(false)` for everyone but the archive's actor reading the
/// commit history, and for the old owner of an owed transfer; `None` when
/// neither is owed. It comes before an owed registration and before the
/// registration check, so neither a registration still owed to the creator
/// nor a provider that has dropped the archived object, or still names the
/// old owner, reopens the document (`proofs/tla/OwnerTransfer.tla`,
/// `DenyFromCommit`).
pub(crate) async fn decided_by_owed_archive(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
    for_commit_history: bool,
) -> AcpResult<Option<bool>> {
    let denial = owed_denial(acp, projection, identity, policy_id, resource_name, doc_id).await?;
    match denial {
        acp::OwedDenial::Archived => {}
        acp::OwedDenial::Always => return Ok(Some(false)),
        acp::OwedDenial::None | acp::OwedDenial::UnlessOwner => return Ok(None),
    }
    spared_by_owed_archive(
        acp,
        projection,
        identity,
        policy_id,
        resource_name,
        doc_id,
        for_commit_history,
    )
    .await
    .map(Some)
}

/// What the changes the transaction sees unsettled on a document, its own
/// staged ones included, decide for `identity` before the provider is asked:
/// `Some(false)` when a relationship delete or the document's archive denies
/// it, `Some(true)` when the archive spares it
/// ([`spared_by_owed_archive`]), `None` when they decide nothing. A delete
/// spares the owner, as the provider names it.
async fn decided_by_owed(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
    for_commit_history: bool,
) -> AcpResult<Option<bool>> {
    let denial = owed_denial(acp, projection, identity, policy_id, resource_name, doc_id).await?;
    let denied = match (denial, identity.did()) {
        (acp::OwedDenial::None, _) => false,
        (acp::OwedDenial::Archived, _) => {
            return spared_by_owed_archive(
                acp,
                projection,
                identity,
                policy_id,
                resource_name,
                doc_id,
                for_commit_history,
            )
            .await
            .map(Some)
        }
        (acp::OwedDenial::Always, _) | (acp::OwedDenial::UnlessOwner, None) => true,
        (acp::OwedDenial::UnlessOwner, Some(actor)) => {
            let owner = acp
                .get_doc_owner(policy_id, resource_name, doc_id)
                .await?
                .map(|owner| acp.canonical_actor(&owner));
            owner != Some(acp.canonical_actor(actor))
        }
    };
    Ok(denied.then_some(false))
}

/// [`decided_by_owed`] inside an engine retry attempt: the owner comes from
/// the request memo, and a miss exits the attempt to ask the provider.
#[allow(clippy::too_many_arguments)]
async fn decided_by_owed_with_inputs(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
    for_commit_history: bool,
    inputs: &crate::prepared::PreparedInputMemo,
) -> crate::error::Result<Option<bool>> {
    let acp_error = crate::error::QueryError::from_acp;
    let denial = owed_denial(acp, projection, identity, policy_id, resource_name, doc_id)
        .await
        .map_err(acp_error)?;
    let actor = match (denial, identity.did()) {
        (acp::OwedDenial::None, _) => return Ok(None),
        (acp::OwedDenial::Archived, _) => {
            return spared_by_owed_archive(
                acp,
                projection,
                identity,
                policy_id,
                resource_name,
                doc_id,
                for_commit_history,
            )
            .await
            .map(Some)
            .map_err(acp_error)
        }
        (acp::OwedDenial::Always, _) | (acp::OwedDenial::UnlessOwner, None) => {
            return Ok(Some(false))
        }
        (acp::OwedDenial::UnlessOwner, Some(actor)) => actor,
    };
    let requester = identity.did().map(Did::as_str).unwrap_or("anonymous");
    let bearer = identity
        .did()
        .and_then(|did| acp.bearer_token_for(did.as_str()));
    let exact_request =
        serde_json::to_vec(&(requester, "owner", policy_id, resource_name, doc_id, bearer))
            .map_err(|error| crate::error::QueryError::execution(error.to_string()))?;
    let request = crate::prepared::PreparedInputRequest::new(
        crate::prepared::PreparedInputKind::AcpDecision,
        exact_request,
    );
    let Some(response) = inputs.get(&request) else {
        return Err(crate::error::QueryError::NeedsInput(request));
    };
    let owner: Option<Did> = serde_json::from_slice(&response).map_err(|error| {
        crate::error::QueryError::execution(format!("cached ACP response is invalid: {error}"))
    })?;
    let denied = owner.map(|owner| acp.canonical_actor(&owner)) != Some(acp.canonical_actor(actor));
    Ok(denied.then_some(false))
}

fn is_creator(identity: &Identity, creator: &Did) -> bool {
    matches!(identity, Identity::Authenticated(did) if did == creator)
}

/// Resolve document registration using an explicit request/transaction projection.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "the provider's answer, which every caller reads as an ACP result"
    )
)]
pub async fn document_registration_with_projection(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
) -> AcpResult<DocumentRegistration> {
    if owed_creator(acp, projection, policy_id, resource_name, doc_id)
        .await?
        .is_some()
    {
        return Ok(DocumentRegistration::Live);
    }
    let answer = acp
        .document_registration(policy_id, resource_name, doc_id)
        .await?;
    stated_in_transaction(projection, answer, policy_id, resource_name, doc_id).await
}

/// Whether the transaction behind `projection` sees a record that the
/// document has no owner: such a document is open to everyone unless it is
/// closed, before the transaction that stored its first block commits as
/// after it.
async fn stated_through(
    projection: Option<&AcpRegistrationProjection>,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
) -> AcpResult<bool> {
    match projection {
        Some(projection) => {
            projection
                .states_no_owner(policy_id, resource_name, doc_id)
                .await
        }
        None => Ok(false),
    }
}

/// A provider's answer about a document, read with the no-owner records the
/// transaction sees, its own included: a document whose first block this
/// transaction stored with the statement that it has no owner is public
/// before the commit, as it is after it ([`acp::unowned`]).
async fn stated_in_transaction(
    projection: Option<&AcpRegistrationProjection>,
    answer: DocumentRegistration,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
) -> AcpResult<DocumentRegistration> {
    let waits = matches!(
        answer,
        DocumentRegistration::Awaited | DocumentRegistration::Live
    );
    match projection {
        Some(projection)
            if waits
                && projection
                    .states_no_owner(policy_id, resource_name, doc_id)
                    .await? =>
        {
            Ok(DocumentRegistration::Public)
        }
        _ => Ok(answer),
    }
}

/// Resolve registration state from attempt-local projection, the live
/// transaction provider, or an exact request memo for external providers.
pub async fn document_registration_with_prepared_inputs(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
    inputs: Option<&crate::prepared::PreparedInputMemo>,
) -> crate::error::Result<DocumentRegistration> {
    if owed_creator(acp, projection, policy_id, resource_name, doc_id)
        .await
        .map_err(crate::error::QueryError::from_acp)?
        .is_some()
    {
        return Ok(DocumentRegistration::Live);
    }
    let Some(inputs) = inputs.filter(|_| !acp.supports_transactions()) else {
        return document_registration_with_projection(
            acp,
            projection,
            policy_id,
            resource_name,
            doc_id,
        )
        .await
        .map_err(crate::error::QueryError::from_acp);
    };
    let bearer = identity
        .did()
        .and_then(|did| acp.bearer_token_for(did.as_str()));
    let exact_request = serde_json::to_vec(&(
        identity.did().map(Did::as_str).unwrap_or("anonymous"),
        "registration",
        policy_id,
        resource_name,
        doc_id,
        bearer,
    ))
    .map_err(|error| crate::error::QueryError::execution(error.to_string()))?;
    let request = crate::prepared::PreparedInputRequest::new(
        crate::prepared::PreparedInputKind::AcpDecision,
        exact_request,
    );
    let Some(response) = inputs.get(&request) else {
        return Err(crate::error::QueryError::NeedsInput(request));
    };
    let answer = serde_json::from_slice(&response).map_err(|error| {
        crate::error::QueryError::execution(format!("cached ACP response is invalid: {error}"))
    })?;
    stated_in_transaction(projection, answer, policy_id, resource_name, doc_id)
        .await
        .map_err(crate::error::QueryError::from_acp)
}

/// Check document access using an explicit request/transaction projection.
#[allow(clippy::too_many_arguments)]
pub async fn check_doc_access_with_projection(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    permission: DocumentPermission,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
    for_commit_history: bool,
) -> crate::Result<bool> {
    check_doc_access_with_projection_acp(
        acp,
        projection,
        identity,
        permission,
        policy_id,
        resource_name,
        doc_id,
        for_commit_history,
    )
    .await
    .map_err(crate::error::QueryError::from)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn check_doc_access_with_projection_acp(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    permission: DocumentPermission,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
    for_commit_history: bool,
) -> AcpResult<bool> {
    if let Some(decided) = decided_by_owed_archive(
        acp,
        projection,
        identity,
        policy_id,
        resource_name,
        doc_id,
        for_commit_history,
    )
    .await?
    {
        return Ok(decided);
    }
    if let Some(reader) = owed_reader(acp, projection, policy_id, resource_name, doc_id).await? {
        return Ok(is_owed_reader(identity, reader));
    }
    if stated_through(projection, policy_id, resource_name, doc_id).await? {
        return Ok(acp
            .document_registration(policy_id, resource_name, doc_id)
            .await?
            != DocumentRegistration::Closed);
    }
    if let Some(decided) = decided_by_owed(
        acp,
        projection,
        identity,
        policy_id,
        resource_name,
        doc_id,
        for_commit_history,
    )
    .await?
    {
        return Ok(decided);
    }
    acp.check_doc_access(identity, permission, policy_id, resource_name, doc_id)
        .await
}

/// Resolve a document permission through the request memo when running inside
/// an engine retry attempt. A cache miss exits the attempt so the caller can
/// ask the external ACP provider and re-enter with the exact answer.
#[allow(clippy::too_many_arguments)]
pub async fn check_doc_access_with_prepared_inputs(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    permission: DocumentPermission,
    policy_id: &str,
    resource_name: &str,
    doc_id: &str,
    for_commit_history: bool,
    inputs: Option<&crate::prepared::PreparedInputMemo>,
) -> crate::error::Result<bool> {
    if let Some(decided) = decided_by_owed_archive(
        acp,
        projection,
        identity,
        policy_id,
        resource_name,
        doc_id,
        for_commit_history,
    )
    .await
    .map_err(crate::error::QueryError::from_acp)?
    {
        return Ok(decided);
    }
    // A registration this transaction owes overrides remote state, while
    // transaction-capable providers stay live so their reads participate in OCC.
    if let Some(reader) = owed_reader(acp, projection, policy_id, resource_name, doc_id)
        .await
        .map_err(crate::error::QueryError::from_acp)?
    {
        return Ok(is_owed_reader(identity, reader));
    }
    let Some(inputs) = inputs.filter(|_| !acp.supports_transactions()) else {
        return check_doc_access_with_projection_acp(
            acp,
            projection,
            identity,
            permission,
            policy_id,
            resource_name,
            doc_id,
            for_commit_history,
        )
        .await
        .map_err(crate::error::QueryError::from_acp);
    };
    if stated_through(projection, policy_id, resource_name, doc_id)
        .await
        .map_err(crate::error::QueryError::from_acp)?
    {
        return Ok(document_registration_with_prepared_inputs(
            acp,
            projection,
            identity,
            policy_id,
            resource_name,
            doc_id,
            Some(inputs),
        )
        .await?
            != DocumentRegistration::Closed);
    }
    if let Some(decided) = decided_by_owed_with_inputs(
        acp,
        projection,
        identity,
        policy_id,
        resource_name,
        doc_id,
        for_commit_history,
        inputs,
    )
    .await?
    {
        return Ok(decided);
    }
    let bearer = identity
        .did()
        .and_then(|did| acp.bearer_token_for(did.as_str()));
    let exact_request = serde_json::to_vec(&(
        identity.did().map(Did::as_str).unwrap_or("anonymous"),
        permission.as_str(),
        policy_id,
        resource_name,
        doc_id,
        bearer,
    ))
    .map_err(|error| crate::error::QueryError::execution(error.to_string()))?;
    let request = crate::prepared::PreparedInputRequest::new(
        crate::prepared::PreparedInputKind::AcpDecision,
        exact_request,
    );
    let Some(response) = inputs.get(&request) else {
        return Err(crate::error::QueryError::NeedsInput(request));
    };
    serde_json::from_slice(&response).map_err(|error| {
        crate::error::QueryError::execution(format!("cached ACP response is invalid: {error}"))
    })
}

/// Resolve shared object/branchable read permissions from the request memo while
/// retaining live transaction reads and attempt-local projected registrations.
#[allow(clippy::too_many_arguments)]
pub async fn check_doc_read_access_with_prepared_inputs(
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    collection_id: &str,
    is_branchable: bool,
    doc_id: &str,
    inputs: Option<&crate::prepared::PreparedInputMemo>,
) -> crate::error::Result<bool> {
    check_doc_read_access_as(
        &RequestContext::ambient(),
        acp,
        projection,
        identity,
        policy_id,
        resource_name,
        collection_id,
        is_branchable,
        doc_id,
        inputs,
    )
    .await
}

/// [`check_doc_read_access_with_prepared_inputs`] for the request `context`
/// serves: an authenticated reader whose node access grants it `bypass-dac`
/// reads every document.
#[allow(clippy::too_many_arguments)]
async fn doc_read_access(
    context: &RequestContext,
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    collection_id: &str,
    is_branchable: bool,
    doc_id: &str,
    inputs: Option<&crate::prepared::PreparedInputMemo>,
    for_commit_history: bool,
) -> crate::error::Result<bool> {
    use acp::read_access::DocAccess;

    if identity.is_authenticated() && context.dac_bypass() {
        return Ok(true);
    }
    let Some(inputs) = inputs.filter(|_| !acp.supports_transactions()) else {
        let checker = crate::txn::OverlayChecker {
            acp,
            projection,
            identity,
            for_commit_history,
        };
        return acp::read_access::check_doc_read_access(
            &checker,
            policy_id,
            resource_name,
            collection_id,
            is_branchable,
            doc_id,
        )
        .await
        .map_err(crate::error::QueryError::from_acp);
    };

    async fn access_for_object(
        acp: &dyn DocumentACP,
        projection: Option<&AcpRegistrationProjection>,
        identity: &Identity,
        policy_id: &str,
        resource_name: &str,
        object_id: &str,
        inputs: &crate::prepared::PreparedInputMemo,
        for_commit_history: bool,
    ) -> crate::error::Result<DocAccess> {
        if let Some(decided) = decided_by_owed_archive(
            acp,
            projection,
            identity,
            policy_id,
            resource_name,
            object_id,
            for_commit_history,
        )
        .await
        .map_err(crate::error::QueryError::from_acp)?
        {
            return Ok(DocAccess {
                has_access: decided,
                explicit: true,
            });
        }
        if let Some(reader) = owed_reader(acp, projection, policy_id, resource_name, object_id)
            .await
            .map_err(crate::error::QueryError::from_acp)?
        {
            return Ok(DocAccess {
                has_access: is_owed_reader(identity, reader),
                explicit: true,
            });
        }

        let bearer = identity
            .did()
            .and_then(|did| acp.bearer_token_for(did.as_str()));
        let request_bytes = serde_json::to_vec(&(
            identity.did().map(Did::as_str).unwrap_or("anonymous"),
            "registration",
            policy_id,
            resource_name,
            object_id,
            bearer,
        ))
        .map_err(|error| crate::error::QueryError::execution(error.to_string()))?;
        let request = crate::prepared::PreparedInputRequest::new(
            crate::prepared::PreparedInputKind::AcpDecision,
            request_bytes,
        );
        let Some(response) = inputs.get(&request) else {
            return Err(crate::error::QueryError::NeedsInput(request));
        };
        let answer = serde_json::from_slice::<DocumentRegistration>(&response)
            .map_err(|error| crate::error::QueryError::execution(error.to_string()))?;
        let registration =
            stated_in_transaction(projection, answer, policy_id, resource_name, object_id)
                .await
                .map_err(crate::error::QueryError::from_acp)?;
        match registration {
            DocumentRegistration::Public => {
                return Ok(DocAccess {
                    has_access: true,
                    explicit: false,
                });
            }
            // Its creator's registration is on its way: until it lands
            // nobody reads the object, and no collection policy opens it.
            DocumentRegistration::Awaited => {
                return Ok(DocAccess {
                    has_access: false,
                    explicit: true,
                });
            }
            DocumentRegistration::Closed => {
                return Ok(DocAccess {
                    has_access: false,
                    // Where absence is public, closed is an archived object or a
                    // retired policy, which no collection policy reopens.
                    explicit: acp.unregistered_documents_are_public(),
                });
            }
            DocumentRegistration::Live => {}
        }
        let allowed = check_doc_access_with_prepared_inputs(
            acp,
            projection,
            identity,
            DocumentPermission::Read,
            policy_id,
            resource_name,
            object_id,
            for_commit_history,
            Some(inputs),
        )
        .await?;
        Ok(DocAccess {
            has_access: allowed,
            explicit: true,
        })
    }

    if !doc_id.is_empty() {
        let object = access_for_object(
            acp,
            projection,
            identity,
            policy_id,
            resource_name,
            doc_id,
            inputs,
            for_commit_history,
        )
        .await?;
        if object.explicit || !is_branchable {
            return Ok(object.has_access);
        }
    }
    if is_branchable {
        let collection = access_for_object(
            acp,
            projection,
            identity,
            policy_id,
            resource_name,
            collection_id,
            inputs,
            for_commit_history,
        )
        .await?;
        if !collection.has_access {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Read access for a document.
#[allow(clippy::too_many_arguments)]
pub async fn check_doc_read_access_as(
    context: &RequestContext,
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    collection_id: &str,
    is_branchable: bool,
    doc_id: &str,
    inputs: Option<&crate::prepared::PreparedInputMemo>,
) -> crate::error::Result<bool> {
    doc_read_access(
        context,
        acp,
        projection,
        identity,
        policy_id,
        resource_name,
        collection_id,
        is_branchable,
        doc_id,
        inputs,
        false,
    )
    .await
}

/// Read access for one document's commit history.
#[allow(clippy::too_many_arguments)]
pub async fn check_commit_read_access_as(
    context: &RequestContext,
    acp: &dyn DocumentACP,
    projection: Option<&AcpRegistrationProjection>,
    identity: &Identity,
    policy_id: &str,
    resource_name: &str,
    collection_id: &str,
    is_branchable: bool,
    doc_id: &str,
    inputs: Option<&crate::prepared::PreparedInputMemo>,
) -> crate::error::Result<bool> {
    doc_read_access(
        context,
        acp,
        projection,
        identity,
        policy_id,
        resource_name,
        collection_id,
        is_branchable,
        doc_id,
        inputs,
        true,
    )
    .await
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

    /// Register work which runs only if this transaction ends without
    /// committing.
    fn on_abort(&self, _callback: storage::corekv::OnAbort) -> crate::error::Result<()> {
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

    /// Get transaction-scoped projection for external ACP registration writes.
    fn acp_registration_projection(&self) -> Option<Arc<AcpRegistrationProjection>> {
        None
    }

    /// The provider owner answers this transaction used, kept for its commit
    /// to confirm. `None` where a transaction keeps none: an owner answer from
    /// a provider that cannot join the transaction is then refused.
    fn observed_owners(&self) -> Option<Arc<super::ObservedOwners>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_unregistered_doc_denies_overlay_and_shared_reads() {
        workers::block_on(async {
            use acp::read_access::{check_doc_read_access, ObjectAccessChecker};
            let acp = NoopDocumentAcp::public(false);
            let projection = AcpRegistrationProjection::detached();
            let checker = crate::txn::OverlayChecker {
                acp: &acp,
                projection: Some(&projection),
                identity: &Identity::Anonymous,
                for_commit_history: false,
            };
            let absent = checker
                .object_access("policy", "User", "doc-1")
                .await
                .unwrap();
            assert!(!absent.has_access);
            assert!(!absent.explicit);
            assert!(!check_doc_read_access(
                &checker,
                "policy",
                "User",
                "collection",
                false,
                "doc-1",
            )
            .await
            .unwrap());
        })
        .unwrap()
    }

    #[test]
    fn unregistered_branchable_doc_falls_back_to_collection_policy() {
        workers::block_on(async {
            let projection = AcpRegistrationProjection::detached();
            let memo = crate::prepared::PreparedInputMemo::default();
            let doc_request = crate::prepared::PreparedInputRequest::new(
                crate::prepared::PreparedInputKind::AcpDecision,
                serde_json::to_vec(&(
                    "anonymous",
                    "registration",
                    "policy",
                    "User",
                    "doc-1",
                    None::<String>,
                ))
                .unwrap(),
            );
            let public = serde_json::to_vec(&DocumentRegistration::Public).unwrap();
            assert_eq!(&*memo.insert(doc_request, public.as_slice()), public);
            let request_bytes = serde_json::to_vec(&(
                "anonymous",
                "registration",
                "policy",
                "User",
                "collection-1",
                None::<String>,
            ))
            .unwrap();
            let request = crate::prepared::PreparedInputRequest::new(
                crate::prepared::PreparedInputKind::AcpDecision,
                request_bytes,
            );
            let live = serde_json::to_vec(&DocumentRegistration::Live).unwrap();
            memo.insert(request, std::sync::Arc::<[u8]>::from(live));
            let permission_request = crate::prepared::PreparedInputRequest::new(
                crate::prepared::PreparedInputKind::AcpDecision,
                serde_json::to_vec(&(
                    "anonymous",
                    "read",
                    "policy",
                    "User",
                    "collection-1",
                    None::<String>,
                ))
                .unwrap(),
            );
            memo.insert(
                permission_request,
                std::sync::Arc::<[u8]>::from(b"false".as_slice()),
            );

            let allowed = check_doc_read_access_with_prepared_inputs(
                &NoopDocumentAcp::public(true),
                Some(&projection),
                &Identity::Anonymous,
                "policy",
                "User",
                "collection-1",
                true,
                "doc-1",
                Some(&memo),
            )
            .await
            .unwrap();
            assert!(
                !allowed,
                "a public unregistered object still falls back to its branchable collection"
            );
        })
        .unwrap()
    }

    #[test]
    fn archived_document_is_closed_before_collection_policy() {
        workers::block_on(async {
            use acp::read_access::{check_doc_read_access, ObjectAccessChecker};

            let acp = NoopDocumentAcp::archived_in_readable("collection-1");
            let checker = crate::txn::OverlayChecker {
                acp: &acp,
                projection: None,
                identity: &Identity::Anonymous,
                for_commit_history: false,
            };
            assert!(
                checker
                    .object_access("policy", "User", "collection-1")
                    .await
                    .unwrap()
                    .has_access,
                "the collection policy grants the read"
            );
            let allowed =
                check_doc_read_access(&checker, "policy", "User", "collection-1", true, "doc-1")
                    .await
                    .unwrap();
            assert!(
                !allowed,
                "an archived object must not fall back to its collection policy"
            );
        })
        .unwrap()
    }

    /// The direct checker, which the p2p read gate, block verification and
    /// KMS key release use, keeps an archived object of a branchable
    /// collection closed although the collection policy grants the read.
    #[test]
    fn archived_document_is_closed_to_the_direct_checker_before_collection_policy() {
        workers::block_on(async {
            use acp::read_access::{check_doc_read_access, DirectChecker, ObjectAccessChecker};

            let acp = NoopDocumentAcp::archived_in_readable("collection-1");
            let checker = DirectChecker {
                acp: &acp,
                identity: &Identity::Anonymous,
            };
            assert!(
                checker
                    .object_access("policy", "User", "collection-1")
                    .await
                    .unwrap()
                    .has_access,
                "the collection policy grants the read"
            );
            assert!(
                !check_doc_read_access(&checker, "policy", "User", "collection-1", true, "doc-1")
                    .await
                    .unwrap(),
                "an archived object must not fall back to its collection policy"
            );
        })
        .unwrap()
    }

    /// The prepared-input read of an external provider keeps an archived
    /// object of a branchable collection closed although the collection
    /// policy grants the read.
    #[test]
    fn archived_document_is_closed_to_prepared_inputs_before_collection_policy() {
        workers::block_on(async {
            let memo = crate::prepared::PreparedInputMemo::default();
            let answer = |kind: &str, object: &str, response: Vec<u8>| {
                let request = crate::prepared::PreparedInputRequest::new(
                    crate::prepared::PreparedInputKind::AcpDecision,
                    serde_json::to_vec(&(
                        "anonymous",
                        kind,
                        "policy",
                        "User",
                        object,
                        None::<String>,
                    ))
                    .unwrap(),
                );
                memo.insert(request, std::sync::Arc::<[u8]>::from(response));
            };
            let encode = |registration| serde_json::to_vec(&registration).unwrap();
            answer(
                "registration",
                "doc-1",
                encode(DocumentRegistration::Closed),
            );
            answer(
                "registration",
                "collection-1",
                encode(DocumentRegistration::Live),
            );
            answer("read", "collection-1", b"true".to_vec());

            let acp = NoopDocumentAcp::public(true);
            assert!(
                check_doc_read_access_with_prepared_inputs(
                    &acp,
                    None,
                    &Identity::Anonymous,
                    "policy",
                    "User",
                    "collection-1",
                    true,
                    "collection-1",
                    Some(&memo),
                )
                .await
                .unwrap(),
                "the collection policy grants the read"
            );
            assert!(
                !check_doc_read_access_with_prepared_inputs(
                    &acp,
                    None,
                    &Identity::Anonymous,
                    "policy",
                    "User",
                    "collection-1",
                    true,
                    "doc-1",
                    Some(&memo),
                )
                .await
                .unwrap(),
                "an archived object must not fall back to its collection policy"
            );
        })
        .unwrap()
    }

    /// The direct checker and the transaction overlay keep a document whose
    /// registration is awaited closed although the policy of its branchable
    /// collection grants the read.
    #[test]
    fn awaited_document_is_closed_to_the_direct_checker_and_the_overlay() {
        workers::block_on(async {
            use acp::read_access::{check_doc_read_access, DirectChecker, ObjectAccessChecker};

            let acp = NoopDocumentAcp::awaiting_in_readable("collection-1");
            let direct = DirectChecker {
                acp: &acp,
                identity: &Identity::Anonymous,
            };
            let projection = AcpRegistrationProjection::detached();
            let overlay = crate::txn::OverlayChecker {
                acp: &acp,
                projection: Some(&projection),
                identity: &Identity::Anonymous,
                for_commit_history: false,
            };
            let checkers: [&dyn ObjectAccessChecker; 2] = [&direct, &overlay];
            for checker in checkers {
                assert!(
                    checker
                        .object_access("policy", "User", "collection-1")
                        .await
                        .unwrap()
                        .has_access,
                    "the collection policy grants the read"
                );
                let awaited = checker
                    .object_access("policy", "User", "doc-1")
                    .await
                    .unwrap();
                assert!(!awaited.has_access && awaited.explicit);
                assert!(
                    !check_doc_read_access(
                        checker,
                        "policy",
                        "User",
                        "collection-1",
                        true,
                        "doc-1"
                    )
                    .await
                    .unwrap(),
                    "an awaited document must not fall back to its collection policy"
                );
            }
        })
        .unwrap()
    }

    /// A document whose creator's registration is awaited is read by
    /// nobody, and the policy of its branchable collection, which grants the
    /// read, does not open it: the document will have an owner.
    #[test]
    fn awaited_document_is_closed_to_prepared_inputs_before_collection_policy() {
        workers::block_on(async {
            let memo = crate::prepared::PreparedInputMemo::default();
            let answer = |kind: &str, object: &str, response: Vec<u8>| {
                let request = crate::prepared::PreparedInputRequest::new(
                    crate::prepared::PreparedInputKind::AcpDecision,
                    serde_json::to_vec(&(
                        "anonymous",
                        kind,
                        "policy",
                        "User",
                        object,
                        None::<String>,
                    ))
                    .unwrap(),
                );
                memo.insert(request, std::sync::Arc::<[u8]>::from(response));
            };
            let encode = |registration| serde_json::to_vec(&registration).unwrap();
            answer(
                "registration",
                "doc-1",
                encode(DocumentRegistration::Awaited),
            );
            answer(
                "registration",
                "doc-2",
                encode(DocumentRegistration::Public),
            );
            answer(
                "registration",
                "collection-1",
                encode(DocumentRegistration::Live),
            );
            answer("read", "collection-1", b"true".to_vec());

            let acp = NoopDocumentAcp::public(true);
            let reads = |branchable: bool, doc: &'static str| {
                let (acp, memo) = (&acp, &memo);
                async move {
                    check_doc_read_access_with_prepared_inputs(
                        acp,
                        None,
                        &Identity::Anonymous,
                        "policy",
                        "User",
                        "collection-1",
                        branchable,
                        doc,
                        Some(memo),
                    )
                    .await
                    .unwrap()
                }
            };
            assert!(!reads(false, "doc-1").await, "awaited is not public");
            assert!(
                !reads(true, "doc-1").await,
                "an awaited document must not fall back to its collection policy"
            );
            assert!(reads(false, "doc-2").await, "no owner is public");
            assert!(
                reads(true, "doc-2").await,
                "a document with no owner is read as its collection is"
            );
        })
        .unwrap()
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl DocumentACP for NoopDocumentAcp {
        fn unregistered_documents_are_public(&self) -> bool {
            self.public
        }

        async fn register_doc_object(
            &self,
            _identity: &Did,
            _policy_id: &str,
            _resource_name: &str,
            _doc_id: &str,
            _relationships: &[acp::DerivedRelationship],
        ) -> AcpResult<()> {
            Ok(())
        }

        async fn is_doc_registered(
            &self,
            _policy_id: &str,
            _resource_name: &str,
            doc_id: &str,
        ) -> AcpResult<bool> {
            Ok(self.readable_object == Some(doc_id))
        }

        async fn is_doc_unregistered(
            &self,
            _policy_id: &str,
            _resource_name: &str,
            doc_id: &str,
        ) -> AcpResult<bool> {
            Ok(self.unregistered && self.readable_object != Some(doc_id))
        }

        async fn document_registration(
            &self,
            _policy_id: &str,
            _resource_name: &str,
            doc_id: &str,
        ) -> AcpResult<DocumentRegistration> {
            Ok(if self.readable_object == Some(doc_id) {
                DocumentRegistration::Live
            } else if self.awaited {
                DocumentRegistration::Awaited
            } else if self.public && self.unregistered {
                DocumentRegistration::Public
            } else {
                DocumentRegistration::Closed
            })
        }

        async fn get_doc_owner(
            &self,
            _policy_id: &str,
            _resource_name: &str,
            _doc_id: &str,
        ) -> AcpResult<Option<Did>> {
            Ok(None)
        }

        async fn check_doc_access(
            &self,
            _identity: &Identity,
            _permission: DocumentPermission,
            _policy_id: &str,
            _resource_name: &str,
            doc_id: &str,
        ) -> AcpResult<bool> {
            Ok(self.readable_object == Some(doc_id))
        }

        async fn add_actor_relationship(
            &self,
            _requestor: &Did,
            _target: &Did,
            _policy_id: &str,
            _collection_id: &str,
            _doc_id: &str,
            _relation: &str,
            _managing_relations: &[String],
        ) -> AcpResult<bool> {
            Ok(false)
        }

        async fn delete_actor_relationship(
            &self,
            _requestor: &Did,
            _target: &Did,
            _policy_id: &str,
            _collection_id: &str,
            _doc_id: &str,
            _relation: &str,
            _managing_relations: &[String],
        ) -> AcpResult<bool> {
            Ok(false)
        }

        async fn unregister_doc_object(
            &self,
            _policy_id: &str,
            _resource_name: &str,
            _doc_id: &str,
        ) -> AcpResult<()> {
            Ok(())
        }
    }

    struct NoopDocumentAcp {
        public: bool,
        unregistered: bool,
        /// The one object that is registered and readable by everyone.
        readable_object: Option<&'static str>,
        /// Every other object awaits its creator's registration.
        awaited: bool,
    }

    impl NoopDocumentAcp {
        fn public(public: bool) -> Self {
            Self {
                public,
                unregistered: true,
                readable_object: None,
                awaited: false,
            }
        }

        /// Every object archived but `collection`, whose policy grants reads.
        fn archived_in_readable(collection: &'static str) -> Self {
            Self {
                public: true,
                unregistered: false,
                readable_object: Some(collection),
                awaited: false,
            }
        }

        /// Every object awaiting its registration but `collection`, whose
        /// policy grants reads.
        fn awaiting_in_readable(collection: &'static str) -> Self {
            Self {
                awaited: true,
                ..Self::archived_in_readable(collection)
            }
        }
    }
}

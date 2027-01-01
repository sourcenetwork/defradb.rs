//! Shared document/collection read-access rule.

use async_trait::async_trait;
use storage::corekv::MaybeSendSync;

use crate::{DocumentACP, DocumentPermission, Identity, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocAccess {
    pub has_access: bool,
    pub explicit: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait ObjectAccessChecker: MaybeSendSync {
    async fn object_access(
        &self,
        policy_id: &str,
        resource_name: &str,
        object_id: &str,
    ) -> Result<DocAccess>;
}

/// Object access straight through a document ACP. A caller whose request
/// holds the NAC `bypass-dac` privilege checks it before this rule runs, as
/// Go's checkDocAccess checks canDACBypass first on every path.
pub struct DirectChecker<'a> {
    pub acp: &'a dyn DocumentACP,
    pub identity: &'a Identity,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ObjectAccessChecker for DirectChecker<'_> {
    async fn object_access(
        &self,
        policy_id: &str,
        resource_name: &str,
        object_id: &str,
    ) -> Result<DocAccess> {
        match self
            .acp
            .document_registration(policy_id, resource_name, object_id)
            .await?
        {
            crate::DocumentRegistration::Public => {
                return Ok(DocAccess {
                    has_access: true,
                    explicit: false,
                });
            }
            // Its creator's registration is on its way: until it lands
            // nobody reads the object, and no collection policy opens it.
            crate::DocumentRegistration::Awaited => {
                return Ok(DocAccess {
                    has_access: false,
                    explicit: true,
                });
            }
            crate::DocumentRegistration::Closed => {
                return Ok(DocAccess {
                    has_access: false,
                    // Where absence is public, closed is an archived object or a
                    // retired policy, which no collection policy reopens.
                    explicit: self.acp.unregistered_documents_are_public(),
                });
            }
            crate::DocumentRegistration::Live => {}
        }

        let has_access = self
            .acp
            .check_doc_access(
                self.identity,
                DocumentPermission::Read,
                policy_id,
                resource_name,
                object_id,
            )
            .await?;
        Ok(DocAccess {
            has_access,
            explicit: true,
        })
    }
}

/// Branchable read rule. `doc_id == ""` means a collection-level commit.
pub async fn check_doc_read_access(
    checker: &dyn ObjectAccessChecker,
    policy_id: &str,
    resource_name: &str,
    collection_id: &str,
    is_branchable: bool,
    doc_id: &str,
) -> Result<bool> {
    if !doc_id.is_empty() {
        let access = checker
            .object_access(policy_id, resource_name, doc_id)
            .await?;
        if access.explicit || !is_branchable {
            return Ok(access.has_access);
        }
    }

    if is_branchable {
        let access = checker
            .object_access(policy_id, resource_name, collection_id)
            .await?;
        if !access.has_access {
            return Ok(false);
        }
    }

    Ok(true)
}

/// Open a [`crate::ReadAccessSession`] for `acp`, using its native session when
/// implemented or falling back to [`DirectReadSession`].
///
/// Returns `None` (fail closed) if `acp.supports_transactions()` is `true` and
/// cannot bind to a transaction snapshot (`acpstore` absent or binding refused).
pub fn open_read_session(
    acp: std::sync::Arc<dyn DocumentACP>,
    scope: crate::ReadAccessScope,
    acpstore: Option<datastore::NamespaceView>,
) -> Option<Box<dyn crate::ReadAccessSession>> {
    if let Some(session) = acp.open_read_session(&scope, acpstore.clone()) {
        return Some(session);
    }
    DirectReadSession::try_new(acp, scope, acpstore)
        .map(|session| Box::new(session) as Box<dyn crate::ReadAccessSession>)
}

/// Generic [`crate::ReadAccessSession`] adapter over any [`DocumentACP`].
pub struct DirectReadSession {
    acp: std::sync::Arc<dyn DocumentACP>,
    scope: crate::ReadAccessScope,
}

impl DirectReadSession {
    /// Construct a [`DirectReadSession`], failing closed (`None`) when a
    /// transactional provider cannot bind to the scan's `acpstore` snapshot.
    pub fn try_new(
        acp: std::sync::Arc<dyn DocumentACP>,
        scope: crate::ReadAccessScope,
        acpstore: Option<datastore::NamespaceView>,
    ) -> Option<Self> {
        let acp = if acp.supports_transactions() {
            let view = acpstore?;
            if scope.read_only {
                acp.bind_read_transaction(view)?
            } else {
                acp.bind_transaction(view)?
            }
        } else {
            acp
        };
        Some(Self { acp, scope })
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl crate::ReadAccessSession for DirectReadSession {
    async fn plan(&mut self) -> crate::ReadAccessResult<crate::AccessPlan> {
        if self.scope.identity.is_authenticated() && self.scope.dac_bypass {
            return Ok(crate::AccessPlan::AllowAll);
        }
        Ok(crate::AccessPlan::FilterPages)
    }

    async fn evaluate_mask(
        &mut self,
        candidates: &[crate::AccessCandidate<'_>],
        out_mask: &mut [u64],
    ) -> crate::ReadAccessResult<()> {
        if out_mask.len() < crate::words_for(candidates.len()) {
            return Err(crate::ReadAccessError::Internal(
                "access mask buffer shorter than candidate batch".into(),
            ));
        }
        if self.scope.identity.is_authenticated() && self.scope.dac_bypass {
            crate::set_all_bits(out_mask, candidates.len());
            return Ok(());
        }
        crate::clear_mask(out_mask, candidates.len());
        let checker = DirectChecker {
            acp: self.acp.as_ref(),
            identity: &self.scope.identity,
        };
        for (i, candidate) in candidates.iter().enumerate() {
            let Some(doc_id) = candidate.doc_id else {
                continue;
            };
            match check_doc_read_access(
                &checker,
                &self.scope.policy_id,
                &self.scope.resource_name,
                &self.scope.collection_id,
                self.scope.is_branchable,
                doc_id,
            )
            .await
            {
                Ok(true) => crate::set_bit(out_mask, i),
                Ok(false) => {}
                Err(err) if self.scope.strict => {
                    return Err(crate::ReadAccessError::Unavailable {
                        retryable: matches!(err, crate::Error::ProviderUnavailable(_)),
                        message: err.to_string(),
                    });
                }
                Err(err) => {
                    tracing::warn!(
                        %doc_id,
                        policy_id = %self.scope.policy_id,
                        resource_name = %self.scope.resource_name,
                        identity = %self.scope.identity,
                        %err,
                        "Permission check failed in DirectReadSession, denying access"
                    );
                }
            }
        }
        Ok(())
    }
}

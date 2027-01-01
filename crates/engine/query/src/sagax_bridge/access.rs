//! Query-level ACP read session adapter for `sagax` bitmask execution.

use std::sync::Arc;

use acp::{
    clear_mask, open_read_session, set_all_bits, set_bit, words_for, AccessCandidate, AccessPlan,
    DocumentACP, Identity, ReadAccessError, ReadAccessResult, ReadAccessScope, ReadAccessSession,
};
use async_trait::async_trait;
use futures::{stream, StreamExt};
use identity::Did;
use schema::CollectionVersion;

use crate::error::{QueryError, Result};
use crate::fetcher::RawDocStream;
use crate::plan::{AcpRead, AcpReadCheck, MAX_IN_FLIGHT_PERMISSION_CHECKS};
use crate::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};
use crate::txn::AcpRegistrationProjection;

/// Per-request ACP context bound when executing a lowered `sagax` plan against
/// a collection with an access policy.
#[derive(Clone)]
pub(crate) struct QueryAccessContext {
    pub(crate) acp: Arc<dyn DocumentACP>,
    pub(crate) scope: ReadAccessScope,
    pub(crate) projection: Option<Arc<AcpRegistrationProjection>>,
    pub(crate) retry_inputs: Option<PreparedInputMemo>,
}

impl QueryAccessContext {
    /// Build a [`QueryAccessContext`] if `collection` has an active access policy.
    pub(crate) fn bind(
        acp: &Arc<dyn DocumentACP>,
        identity: Option<Did>,
        dac_bypass: bool,
        strict: bool,
        collection: &CollectionVersion,
        projection: Option<Arc<AcpRegistrationProjection>>,
        retry_inputs: Option<PreparedInputMemo>,
    ) -> Option<Self> {
        let policy = collection.policy.as_ref()?;
        Some(Self {
            acp: acp.clone(),
            scope: ReadAccessScope {
                identity: Identity::from(identity),
                policy_id: policy.id.clone(),
                resource_name: policy.resource_name.clone(),
                collection_id: collection.collection_id.clone(),
                is_branchable: collection.is_branchable,
                dac_bypass,
                strict,
                read_only: true,
                full_scan_hint: false,
            },
            projection,
            retry_inputs,
        })
    }

    /// True when the caller bypasses DAC checks for this request.
    pub(crate) fn is_bypass(&self) -> bool {
        self.scope.identity.is_authenticated() && self.scope.dac_bypass
    }

    /// Open a [`ReadAccessSession`] bound to `stream`'s MVCC snapshot when possible,
    /// or an overlay session when external owed projections / prepared inputs are active.
    ///
    /// Returns `None` (fail-closed -> Volcano fallback) if a local transactional ACP
    /// cannot bind to `stream`'s MVCC snapshot.
    pub(crate) fn open_session(
        mut self,
        stream: &dyn RawDocStream,
        full_scan_hint: bool,
    ) -> Option<Box<dyn ReadAccessSession>> {
        self.scope.full_scan_hint = full_scan_hint;
        // Local transactional providers (e.g. ZanzibarDocumentACP) never emit `NeedsInput`
        // and never rely on an external `AcpRegistrationProjection`; always bind them to
        // `stream`'s MVCC `acpstore` snapshot even when the caller prepared a retry memo.
        // If the stream cannot supply a snapshot-bound session, fail closed rather than
        // falling back to latest-committed state.
        if self.acp.supports_transactions() {
            return stream.open_access_session(&self.acp, &self.scope);
        }
        if self.projection.is_none() && self.retry_inputs.is_none() {
            if let Some(session) = stream.open_access_session(&self.acp, &self.scope) {
                return Some(session);
            }
            return open_read_session(self.acp, self.scope, None);
        }
        Some(Box::new(OverlayReadSession::new(self)))
    }
}

/// Map a [`ReadAccessError`] back into the exact [`QueryError`] callers expect.
pub(crate) fn map_read_access_error(err: ReadAccessError) -> QueryError {
    match err {
        ReadAccessError::Unavailable { retryable, .. } => {
            QueryError::AccessCheckUnavailable { retryable }
        }
        ReadAccessError::NeedsInput { request } => QueryError::NeedsInput(
            PreparedInputRequest::new(PreparedInputKind::AcpDecision, request),
        ),
        ReadAccessError::External(source) => match source.downcast::<QueryError>() {
            Ok(query_err) => *query_err,
            Err(other) => QueryError::execution(other.to_string()),
        },
        ReadAccessError::Internal(msg) => QueryError::execution(msg),
    }
}

/// Fallback session for external providers carrying an [`AcpRegistrationProjection`]
/// or [`PreparedInputMemo`] (`NeedsInput` retry loop).
struct OverlayReadSession {
    check: AcpReadCheck,
    retry_inputs: Option<PreparedInputMemo>,
    bypass: bool,
}

impl OverlayReadSession {
    fn new(ctx: QueryAccessContext) -> Self {
        let bypass = ctx.is_bypass();
        let retry_inputs = ctx.retry_inputs.clone();
        let read = AcpRead {
            acp: ctx.acp,
            identity: ctx.scope.identity,
            dac_bypass: ctx.scope.dac_bypass,
            strict: ctx.scope.strict,
            policy_id: ctx.scope.policy_id,
            resource_name: ctx.scope.resource_name,
            collection_id: ctx.scope.collection_id,
            is_branchable: ctx.scope.is_branchable,
        };
        Self {
            check: AcpReadCheck::from_read(read, ctx.projection, ctx.retry_inputs),
            retry_inputs,
            bypass,
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ReadAccessSession for OverlayReadSession {
    async fn plan(&mut self) -> ReadAccessResult<AccessPlan> {
        if self.bypass {
            return Ok(AccessPlan::AllowAll);
        }
        Ok(AccessPlan::FilterPages)
    }

    async fn evaluate_mask(
        &mut self,
        candidates: &[AccessCandidate<'_>],
        out_mask: &mut [u64],
    ) -> ReadAccessResult<()> {
        if out_mask.len() < words_for(candidates.len()) {
            return Err(ReadAccessError::Internal(
                "access mask buffer shorter than candidate batch".into(),
            ));
        }
        if self.bypass {
            set_all_bits(out_mask, candidates.len());
            return Ok(());
        }
        clear_mask(out_mask, candidates.len());
        let check = self.check.clone();
        let items: Vec<(usize, Option<String>)> = candidates
            .iter()
            .enumerate()
            .map(|(i, cand)| (i, cand.doc_id.map(str::to_owned)))
            .collect();
        let mut results = stream::iter(items)
            .map(move |(i, doc_id)| {
                let check = check.clone();
                async move {
                    let Some(doc_id) = doc_id else {
                        return Ok((i, false));
                    };
                    match check.allows(&doc_id).await {
                        Ok(allowed) => Ok((i, allowed)),
                        Err(QueryError::NeedsInput(req)) => Err(ReadAccessError::NeedsInput {
                            request: req.exact_request().to_vec(),
                        }),
                        Err(QueryError::AccessCheckUnavailable { retryable }) => {
                            Err(ReadAccessError::Unavailable {
                                retryable,
                                message: "access check unavailable".into(),
                            })
                        }
                        Err(other) => Err(ReadAccessError::External(Box::new(other))),
                    }
                }
            })
            .buffered(MAX_IN_FLIGHT_PERMISSION_CHECKS);

        // Drain the entire batch so every `NeedsInput` miss in the page is queued
        // onto `retry_inputs` (`answer_wave` resolves the whole page in one wave).
        let mut first_needs_input: Option<Vec<u8>> = None;
        while let Some(res) = results.next().await {
            match res {
                Ok((idx, true)) => set_bit(out_mask, idx),
                Ok((_, false)) => {}
                Err(ReadAccessError::NeedsInput { request }) => {
                    if let Some(ref memo) = self.retry_inputs {
                        memo.want(PreparedInputRequest::new(
                            PreparedInputKind::AcpDecision,
                            request.clone(),
                        ));
                    }
                    if first_needs_input.is_none() {
                        first_needs_input = Some(request);
                    }
                }
                Err(other) => return Err(other),
            }
        }
        if let Some(request) = first_needs_input {
            return Err(ReadAccessError::NeedsInput { request });
        }
        Ok(())
    }
}

/// Evaluate `session.plan()` and map errors into `QueryError`.
pub(crate) async fn plan_session(session: &mut dyn ReadAccessSession) -> Result<AccessPlan> {
    session.plan().await.map_err(map_read_access_error)
}

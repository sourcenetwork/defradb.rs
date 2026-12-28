//! Answering a request from the query a node remembers for its text, and
//! remembering one after a request ran the long way.

use std::sync::Arc;

use acp::nac::NodePermission;
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use super::executor::{await_with_timeout, check_nac_scoped};
use super::nac_scope::ScopedCheck;
use super::turn::{request_actor, turn_acp, Turned};
use super::{CollectionProvider, DocFetcher, QueryRunner};
use crate::error::QueryError;
use crate::executor::{QueryRequest, QueryResponse};
use crate::mapper::Select;
use crate::sagax_bridge::remembered::{RememberedQuery, RequestView};
use crate::txn::TxnTurn;

fn response_of(remembered: &RememberedQuery, value: JsonValue) -> QueryResponse {
    let mut data = serde_json::Map::with_capacity(1);
    data.insert(remembered.output_key.clone(), value);
    QueryResponse::success(JsonValue::Object(data))
}

impl QueryRunner {
    /// `Some` when `request` ends here on `turn`, answered from `remembered`,
    /// refused by node access control, or requesting a remote ACP input; `None`
    /// to run it the usual way.
    pub(super) async fn answer_remembered(
        &self,
        turn: &mut dyn TxnTurn,
        request: &QueryRequest,
        remembered: &Arc<RememberedQuery>,
    ) -> Option<Turned> {
        let ctx = self.context();
        if ctx.collection_version().is_some()
            || request.context.collection_version().is_some()
            || ctx.transactional_authority_required()
            || request.context.transactional_authority_required()
        {
            return None;
        }
        let txn_ctx = turn.context().ok()?;
        let provider = txn_ctx
            .collection_provider()
            .unwrap_or_else(|| self.collection_provider.clone());
        let fetcher = txn_ctx.doc_fetcher();
        let collection = provider
            .get_collection(&remembered.lowered.collection_name)
            .await
            .ok()??;
        if !self.serves_request(
            remembered,
            &collection,
            fetcher.as_ref(),
            request.checks_filter_shapes(),
        ) {
            return None;
        }
        let check = ScopedCheck::collection(
            collection.collection_id.clone(),
            NodePermission::CollectionGet,
        );
        if let Some(refusal) = self
            .refused_by_node_access(
                fetcher.as_ref(),
                &request_actor(request),
                std::slice::from_ref(&check),
                false,
                false,
            )
            .await
        {
            return Some(Turned::Done(refusal));
        }
        let access = if collection.policy.is_some() {
            let bypassed = match self
                .with_decided_dac_bypass(fetcher.as_ref(), request.identity.as_ref())
                .await
            {
                Ok(b) => b,
                Err(error) => return Some(Turned::Done(QueryResponse::error(error.to_string()))),
            };
            let dac_bypass = bypassed
                .as_ref()
                .map_or_else(|| ctx.dac_bypass(), |b| b.context().dac_bypass());
            let scoped_acp = match turn_acp(fetcher.as_ref(), self.acp.clone(), None).await {
                Ok(p) => p,
                Err(error) => return Some(Turned::Done(QueryResponse::error(error.to_string()))),
            };
            // External ACP providers (Vera) rely on statement-level `lent()` scoping and
            // `NeedsInput` retry handling; decline on the remembered shortcut rather than
            // triggering a wave that `Start::Text` retry would discard.
            if !scoped_acp.supports_transactions() {
                return None;
            }
            crate::sagax_bridge::access::QueryAccessContext::bind(
                &scoped_acp,
                request.identity.clone(),
                dac_bypass,
                ctx.strict_access_reads() || request.context.strict_access_reads(),
                &collection,
                None,
                None,
            )
        } else {
            None
        };
        let value = match self
            .run_remembered(remembered, fetcher.as_ref(), access)
            .await
        {
            Ok(Some(value)) => value,
            Ok(None) => return None,
            Err(QueryError::NeedsInput(input)) => {
                return Some(Turned::NeedsInput(input, txn_ctx.doc_mutator()));
            }
            Err(error) => {
                return Some(Turned::Done(QueryResponse::from_query_error(error)));
            }
        };
        Some(Turned::Done(response_of(remembered, value)))
    }

    /// [`answer_remembered`](Self::answer_remembered) for a runner with no
    /// transactions, which reads through its own fetcher: the remembered
    /// answer is exempt from the walk's backstop, as `acp.md` records, so it
    /// reads through `self.fetcher` and not through
    /// [`read_fetcher`](Self::read_fetcher).
    pub(super) async fn answer_remembered_embedded(
        &self,
        request: &QueryRequest,
        remembered: &Arc<RememberedQuery>,
    ) -> Option<QueryResponse> {
        let ctx = self.context();
        if ctx.collection_version().is_some()
            || request.context.collection_version().is_some()
            || ctx.transactional_authority_required()
            || request.context.transactional_authority_required()
        {
            return None;
        }
        let collection = self
            .get_collection(&remembered.lowered.collection_name)
            .await
            .ok()?;
        if !self.serves_request(
            remembered,
            &collection,
            self.fetcher.as_ref(),
            request.checks_filter_shapes(),
        ) {
            return None;
        }
        // External providers requiring `NeedsInput` retry loops fall through to the
        // full embedded path where retry resolution lives.
        if collection.policy.is_some() && !self.acp.supports_transactions() {
            return None;
        }
        let check = ScopedCheck::collection(
            collection.collection_id.clone(),
            NodePermission::CollectionGet,
        );
        if let Some(denial) = check_nac_scoped(self, &request.identity, &check).await {
            return Some(denial);
        }
        let access = if collection.policy.is_some() {
            let bypassed = match self
                .with_decided_dac_bypass(self.fetcher.as_ref(), request.identity.as_ref())
                .await
            {
                Ok(b) => b,
                Err(error) => return Some(QueryResponse::error(error.to_string())),
            };
            let dac_bypass = bypassed
                .as_ref()
                .map_or_else(|| ctx.dac_bypass(), |b| b.context().dac_bypass());
            crate::sagax_bridge::access::QueryAccessContext::bind(
                &self.acp,
                request.identity.clone(),
                dac_bypass,
                ctx.strict_access_reads() || request.context.strict_access_reads(),
                &collection,
                self.acp_registration_projection.clone(),
                self.retry_inputs.clone(),
            )
        } else {
            None
        };
        let value = match self
            .run_remembered(remembered, self.fetcher.as_ref(), access)
            .await
        {
            Ok(Some(value)) => value,
            Ok(None) => return None,
            Err(error) => {
                return Some(QueryResponse::from_query_error(error));
            }
        };
        Some(response_of(remembered, value))
    }

    /// Whether `remembered` is the query this request would build. Decided
    /// before node access control, so a request it does not serve gets the
    /// usual path's answer, including which error comes first.
    fn serves_request(
        &self,
        remembered: &RememberedQuery,
        collection: &Arc<CollectionVersion>,
        fetcher: &dyn DocFetcher,
        checks_filters: bool,
    ) -> bool {
        self.read_validator.is_none()
            && crate::sagax_bridge::is_sagax_eligible_collection(collection)
            && remembered.serves(&RequestView {
                collection,
                query_limits: self.query_limits,
                reads_indexes: fetcher.supports_index_queries(),
                checks_filters,
            })
    }

    /// The rows of `remembered` read through `fetcher`. `Ok(None)` falls back
    /// to the usual path when the fetcher declines raw execution; execution
    /// and timeout errors propagate immediately rather than retrying from
    /// scratch.
    async fn run_remembered(
        &self,
        remembered: &RememberedQuery,
        fetcher: &dyn DocFetcher,
        access: Option<crate::sagax_bridge::access::QueryAccessContext>,
    ) -> crate::error::Result<Option<JsonValue>> {
        let value = match await_with_timeout(
            crate::sagax_bridge::exec::execute_lowered(&remembered.lowered, fetcher, access),
            self.deadline(),
            self.deadline_pool.as_ref(),
        )
        .await
        {
            Ok(Some(value)) => value,
            Ok(None) | Err(crate::error::QueryError::IndexOwed(_)) => return Ok(None),
            Err(err) => return Err(err),
        };
        if let Some(sagax) = &self.sagax {
            sagax.count_answered();
            sagax.count_repeated();
        }
        Ok(Some(value))
    }

    /// Remembers the query `request` just ran the long way, when it is of a
    /// kind the node remembers and nothing held for its text already serves.
    pub(super) async fn remember(
        &self,
        request: &QueryRequest,
        selects: &[Select],
        exhaustive: bool,
        provider: &dyn CollectionProvider,
        fetcher: &dyn DocFetcher,
    ) {
        let Some(sagax) = self
            .sagax
            .as_ref()
            .filter(|sagax| sagax.remembered_budget() > 0)
        else {
            return;
        };
        let [select] = selects else {
            return;
        };
        if request.operation_name.is_some()
            || request.variables.is_some()
            || request.parsed.is_some()
            || self.context().collection_version().is_some()
            || request.context.collection_version().is_some()
            || exhaustive
            || self.read_validator.is_some()
        {
            return;
        }
        let Ok(Some(collection)) = provider.get_collection(&select.collection_name).await else {
            return;
        };
        if !crate::sagax_bridge::is_sagax_eligible_collection(&collection)
            || super::plan::validate_root_select(select, &collection).is_err()
        {
            return;
        }
        let reads_indexes = fetcher.supports_index_queries();
        let filters_checked = request.checks_filter_shapes();
        let view = RequestView {
            collection: &collection,
            query_limits: self.query_limits,
            reads_indexes,
            checks_filters: filters_checked,
        };
        if sagax
            .remembered(&request.query)
            .is_some_and(|held| held.serves(&view))
        {
            return;
        }
        let Ok(Some(lowered)) =
            crate::sagax_bridge::lower::lower_select(select, &collection, sagax, reads_indexes)
        else {
            return;
        };
        sagax.remember(
            &request.query,
            RememberedQuery {
                collection,
                query_limits: self.query_limits,
                reads_indexes,
                filters_checked,
                output_key: select.field.output_name().to_owned(),
                lowered,
            },
        );
    }
}

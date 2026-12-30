//! Answering a request from the query a node remembers for its text, and
//! remembering one after a request ran the long way.

use std::sync::Arc;

use acp::nac::NodePermission;
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use super::executor::{await_with_timeout, check_nac_scoped};
use super::nac_scope::ScopedCheck;
use super::turn::request_actor;
use super::{CollectionProvider, DocFetcher, QueryRunner};
use crate::executor::{QueryRequest, QueryResponse, QueryResponseError};
use crate::mapper::Select;
use crate::sagax_bridge::exec::{execute_lowered, Compiled};
use crate::sagax_bridge::remembered::{RememberedQuery, RequestView};
use crate::txn::TxnTurn;

fn response_of(remembered: &RememberedQuery, value: JsonValue) -> QueryResponse {
    let mut data = serde_json::Map::with_capacity(1);
    data.insert(remembered.output_key.clone(), value);
    QueryResponse::success(JsonValue::Object(data))
}

impl QueryRunner {
    /// `Some` when `request` ends here on `turn`, answered from `remembered`
    /// or refused by node access control; `None` to run it the usual way.
    pub(super) async fn answer_remembered(
        &self,
        turn: &mut dyn TxnTurn,
        request: &QueryRequest,
        remembered: &Arc<RememberedQuery>,
    ) -> Option<QueryResponse> {
        if request.context.collection_version().is_some()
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
            return Some(refusal);
        }
        let value = match self
            .run_remembered(&request.query, remembered, fetcher.as_ref())
            .await
        {
            Ok(Some(value)) => value,
            Ok(None) => return None,
            Err(error) => {
                return Some(QueryResponse::error(QueryResponseError::from_query_error(
                    error,
                )));
            }
        };
        Some(response_of(remembered, value))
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
        let check = ScopedCheck::collection(
            collection.collection_id.clone(),
            NodePermission::CollectionGet,
        );
        if let Some(denial) = check_nac_scoped(self, &request.identity, &check).await {
            return Some(denial);
        }
        let value = match self
            .run_remembered(&request.query, remembered, self.fetcher.as_ref())
            .await
        {
            Ok(Some(value)) => value,
            Ok(None) => return None,
            Err(error) => {
                return Some(QueryResponse::error(QueryResponseError::from_query_error(
                    error,
                )));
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

    /// The rows of `remembered`, the query held for `text`, read through
    /// `fetcher`. `Ok(None)` falls back to the usual path when the fetcher
    /// declines raw execution, or when the compiled engine fails, which
    /// forgets the query. Other errors and a timeout propagate immediately
    /// rather than retrying from scratch.
    async fn run_remembered(
        &self,
        text: &str,
        remembered: &RememberedQuery,
        fetcher: &dyn DocFetcher,
    ) -> crate::error::Result<Option<JsonValue>> {
        let Some(sagax) = self.compiled_queries() else {
            return Ok(None);
        };
        let value = match await_with_timeout(
            execute_lowered(sagax, &remembered.lowered, fetcher),
            self.deadline(),
            self.deadline_pool.as_ref(),
        )
        .await
        {
            Ok(Compiled::Answered(value)) => value,
            Ok(Compiled::Failed) => {
                sagax.forget(text);
                self.end_compiled_runs();
                return Ok(None);
            }
            Ok(Compiled::Declined) | Err(crate::error::QueryError::IndexOwed(_)) => {
                return Ok(None)
            }
            Err(err) => return Err(err),
        };
        sagax.count_answered();
        sagax.count_repeated();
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
            .compiled_queries()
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

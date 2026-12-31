//! Query execution methods for QueryRunner.

mod aggregate;
mod nested;
mod nested_fulltext;
mod nested_profile;
mod relation_aggregate;
mod select;
mod simple;
mod view_blobs;

use identity::Did;
use rapidhash::RapidHashMap;
use serde_json::{Map, Value as JsonValue};
use tracing::instrument;

use crate::error::QueryError;
use crate::error::Result;
use crate::executor::{GqlWarning, QueryResponse, QueryResponseError};
use crate::mapper::Select;
use crate::query_parse::parse_query_with_limits;

use super::{DocFetcher, QueryRunner};

impl QueryRunner {
    /// Execute a GraphQL query, answering its data with any refusals beside it.
    pub async fn execute_query(&self, query: &str) -> QueryResponse {
        self.execute_query_with_identity_and_vars(query, None, None)
            .await
    }

    /// [`Self::execute_query`] as `caller_identity`, for ACP permission checks.
    pub async fn execute_query_with_identity(
        &self,
        query: &str,
        caller_identity: Option<Did>,
    ) -> QueryResponse {
        self.execute_query_with_identity_and_vars(query, caller_identity, None)
            .await
    }

    /// [`Self::execute_query`] with variables.
    pub async fn execute_query_with_identity_and_vars(
        &self,
        query: &str,
        caller_identity: Option<Did>,
        variables: Option<&RapidHashMap<String, JsonValue>>,
    ) -> QueryResponse {
        let mut refusals = Vec::new();
        let answered = self
            .answer_query_with_identity_and_vars(query, caller_identity, variables, &mut refusals)
            .await;
        match answered {
            Ok(data) => QueryResponse {
                data: Some(data),
                errors: refusals
                    .into_iter()
                    .map(QueryResponseError::from_query_error)
                    .collect(),
                extensions: None,
            },
            Err(error) => QueryResponse::error(QueryResponseError::from_query_error(error)),
        }
    }

    /// Answer `query` with variables, an `@export` running as its text.
    async fn answer_query_with_identity_and_vars(
        &self,
        query: &str,
        caller_identity: Option<Did>,
        variables: Option<&RapidHashMap<String, JsonValue>>,
        refusals: &mut Vec<QueryError>,
    ) -> Result<JsonValue> {
        if query.contains("export") {
            if let crate::query_parse::ParsedOperation::Export(plan) =
                crate::query_parse::parse_request_with_limits(
                    query,
                    variables,
                    None,
                    self.query_limits,
                )?
            {
                if plan.is_mutation() {
                    return Err(crate::error::QueryError::parse(
                        "Expected query but got mutation",
                    ));
                }
                return self
                    .execute_export_text(plan, query, caller_identity, variables)
                    .await;
            }
        }
        self.execute_query_internal_with_vars(
            query,
            self.read_fetcher().as_ref(),
            caller_identity,
            variables,
            refusals,
        )
        .await
    }

    /// Execute a GraphQL query with a specific fetcher and identity.
    ///
    /// This is used internally for both regular queries (using the default fetcher)
    /// and transactional queries (using a transaction-scoped fetcher).
    pub(crate) async fn execute_query_internal(
        &self,
        query: &str,
        fetcher: &dyn DocFetcher,
        caller_identity: Option<Did>,
    ) -> QueryResponse {
        let mut refusals = Vec::new();
        let answered = self
            .execute_query_internal_with_vars(query, fetcher, caller_identity, None, &mut refusals)
            .await;
        match answered {
            Ok(data) => QueryResponse {
                data: Some(data),
                errors: refusals
                    .into_iter()
                    .map(QueryResponseError::from_query_error)
                    .collect(),
                extensions: None,
            },
            Err(error) => QueryResponse::error(QueryResponseError::from_query_error(error)),
        }
    }

    /// Execute a GraphQL query with a specific fetcher, identity, and variables.
    pub(crate) async fn execute_query_internal_with_vars(
        &self,
        query: &str,
        fetcher: &dyn DocFetcher,
        caller_identity: Option<Did>,
        variables: Option<&RapidHashMap<String, JsonValue>>,
        refusals: &mut Vec<QueryError>,
    ) -> Result<JsonValue> {
        let selects = parse_query_with_limits(query, variables, self.query_limits)?;

        let mut results = Map::new();
        let mut warnings = Vec::new();

        for select in selects {
            let result = self
                .execute_select_internal(
                    &select,
                    fetcher,
                    caller_identity.clone(),
                    &mut warnings,
                    refusals,
                )
                .await?;
            let key = if select.is_cursor {
                select
                    .cursor_aliases
                    .wrapper_alias
                    .as_deref()
                    .unwrap_or("_cursor")
                    .to_string()
            } else {
                select.field.output_name().to_string()
            };
            results.insert(key, result);
        }

        Ok(JsonValue::Object(results))
    }

    /// Execute already-parsed Select operations with a specific fetcher and identity.
    #[instrument(
        name = "query.execute",
        skip(self, selects, fetcher, caller_identity, warnings, refusals),
        fields(select_count = selects.len() as i64)
    )]
    pub(crate) async fn execute_selects_internal(
        &self,
        selects: &[Select],
        fetcher: &dyn DocFetcher,
        caller_identity: Option<Did>,
        warnings: &mut Vec<GqlWarning>,
        refusals: &mut Vec<QueryError>,
    ) -> Result<JsonValue> {
        let mut results = Map::new();

        for select in selects {
            let result = self
                .execute_select_internal(
                    select,
                    fetcher,
                    caller_identity.clone(),
                    warnings,
                    refusals,
                )
                .await?;
            let key = if select.is_cursor {
                select
                    .cursor_aliases
                    .wrapper_alias
                    .as_deref()
                    .unwrap_or("_cursor")
                    .to_string()
            } else {
                select.field.output_name().to_string()
            };
            results.insert(key, result);
        }

        Ok(JsonValue::Object(results))
    }
}

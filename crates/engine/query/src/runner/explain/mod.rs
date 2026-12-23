mod aggregate;
mod execute;
mod mutation;
mod predict;
mod select;

use identity::Did;
use rapidhash::RapidHashMap;
use serde_json::Value as JsonValue;
use std::sync::Arc;

use crate::error::Result;
use crate::executor::GqlWarning;
use crate::query_parse::{parse_query_with_limits, ExplainType};
use crate::txn::TransactionRegistry;

use super::{DocFetcher, QueryRunner};

impl<F, R> QueryRunner<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    /// Generate an explanation of the query plan.
    ///
    /// Used when queries include the @explain directive.
    /// Supports four modes:
    /// - Simple: Query plan structure without execution
    /// - Execute: Run the query and return plan structure with execution metrics
    /// - Predict: Return plan structure with estimated read costs
    /// - Debug: All plan nodes including internal ones
    ///
    /// Output format matches Go DefraDB:
    /// ```json
    /// {
    ///   "explain": {
    ///     "operationNode": [
    ///       {
    ///         "selectTopNode": {
    ///           "selectNode": { ... "scanNode": { ... } }
    ///         }
    ///       }
    ///     ]
    ///   }
    /// }
    /// ```
    pub async fn explain_query_with_identity(
        &self,
        query: &str,
        caller_identity: Option<Did>,
        explain_type: ExplainType,
    ) -> Result<JsonValue> {
        self.explain_query_with_identity_and_vars(
            query,
            caller_identity,
            explain_type,
            None,
            &mut Vec::new(),
        )
        .await
    }

    /// Generate an explanation of the query plan with variable support. An
    /// executed explain adds the warnings its plans raise to `warnings`.
    pub async fn explain_query_with_identity_and_vars(
        &self,
        query: &str,
        caller_identity: Option<Did>,
        explain_type: ExplainType,
        variables: Option<&RapidHashMap<String, JsonValue>>,
        warnings: &mut Vec<GqlWarning>,
    ) -> Result<JsonValue> {
        let fetcher = self.read_fetcher();
        self.explain_query_with_fetcher(
            query,
            caller_identity,
            explain_type,
            variables,
            warnings,
            fetcher.as_ref(),
        )
        .await
    }

    pub(crate) async fn explain_query_with_fetcher(
        &self,
        query: &str,
        caller_identity: Option<Did>,
        explain_type: ExplainType,
        variables: Option<&RapidHashMap<String, JsonValue>>,
        warnings: &mut Vec<GqlWarning>,
        fetcher: &dyn DocFetcher,
    ) -> Result<JsonValue> {
        match explain_type {
            ExplainType::Simple | ExplainType::Debug => {
                // Simple and Debug modes: explain without execution
                let mut selects = parse_query_with_limits(query, variables, self.query_limits)?;
                if query.contains("@exhaustive") {
                    for s in &mut selects {
                        s.exhaustive = true;
                    }
                }
                let mut operation_children: Vec<JsonValue> = Vec::new();

                for select in selects {
                    // Check if this is a top-level aggregate query (e.g., _avg, _count, _sum)
                    let is_top_level_aggregate = Self::is_top_level_aggregate(&select);

                    // Build the plan explanation for this select
                    let select_node_content =
                        self.explain_select(&select, explain_type, fetcher).await?;

                    if is_top_level_aggregate {
                        // Top-level aggregates use topLevelNode wrapper
                        let top_level_node = self.build_top_level_aggregate_explain(
                            &select,
                            select_node_content,
                            explain_type,
                        );
                        operation_children.push(top_level_node);
                    } else {
                        // Regular queries use selectTopNode wrapper
                        let select_top_node = serde_json::json!({
                            "selectTopNode": select_node_content
                        });
                        operation_children.push(select_top_node);
                    }
                }

                // Wrap all selects in operationNode array (Go's MultiNode pattern)
                Ok(serde_json::json!({
                    "explain": {
                        "operationNode": operation_children
                    }
                }))
            }
            ExplainType::Execute => {
                // Execute mode: run the query and collect metrics
                self.execute_explain_with_vars(query, caller_identity, variables, warnings, fetcher)
                    .await
            }
            ExplainType::Predict => {
                self.predict_query_with_vars(query, variables, caller_identity, warnings)
                    .await
            }
        }
    }

    /// Generate an explanation of the mutation plan.
    ///
    /// Used when mutations include the @explain directive.
    /// Output format matches Go DefraDB with createNode/deleteNode/updateNode/upsertNode.
    pub async fn explain_mutation_with_identity(
        &self,
        mutation_str: &str,
        caller_identity: Option<Did>,
        explain_type: ExplainType,
    ) -> Result<JsonValue> {
        self.explain_mutation_with_identity_in(
            mutation_str,
            caller_identity,
            explain_type,
            None,
            None,
        )
        .await
    }

    pub(crate) async fn explain_mutation_with_identity_in(
        &self,
        mutation_str: &str,
        caller_identity: Option<Did>,
        explain_type: ExplainType,
        mutator: Option<Arc<dyn crate::mutator::DocMutator>>,
        fetcher: Option<Arc<dyn DocFetcher>>,
    ) -> Result<JsonValue> {
        use crate::query_parse::parse_mutations_with_limits;

        match explain_type {
            ExplainType::Simple | ExplainType::Debug => {
                // Simple and Debug modes: explain without execution
                let mutations = parse_mutations_with_limits(mutation_str, None, self.query_limits)?;
                let mut operation_children: Vec<JsonValue> = Vec::new();

                for mutation in mutations {
                    let mutation_explain = self
                        .explain_single_mutation(&mutation, explain_type)
                        .await?;
                    operation_children.push(mutation_explain);
                }

                // Wrap all mutations in operationNode array (Go's MultiNode pattern)
                Ok(serde_json::json!({
                    "explain": {
                        "operationNode": operation_children
                    }
                }))
            }
            ExplainType::Execute => {
                // Execute mode: run the mutation and collect metrics
                self.execute_mutation_explain_on(mutation_str, caller_identity, mutator, fetcher)
                    .await
            }
            ExplainType::Predict => {
                self.predict_mutation_with_identity(mutation_str, caller_identity)
                    .await
            }
        }
    }
}

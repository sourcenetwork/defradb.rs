use acp::Identity;
use identity::Did;
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use serde_json::{Map, Value as JsonValue};
use std::sync::Arc;

use crate::document::documents_to_plan_docs;
use crate::error::{QueryError, Result};
use crate::executor::GqlWarning;
use crate::mapper::{Requestable, Select};
use crate::plan::PermissionFilterNode;
use crate::planner::index_selection::{
    can_be_ordered_by_index, can_or_filter_use_index, estimate_select, select_best_index,
};
use crate::planner::Planner;
use crate::query_parse::{parse_query_with_limits, ExplainType};

use super::super::fetcher::FetcherWrapper;
use super::super::plan;
use super::super::plan_drive;
use super::super::{DocFetcher, QueryRunner};

impl QueryRunner {
    /// Execute the query with variables and return explain output with execution metrics.
    /// Format matches Go DefraDB's executeAndExplainRequest output.
    pub(crate) async fn execute_explain_with_vars(
        &self,
        query: &str,
        caller_identity: Option<Did>,
        variables: Option<&RapidHashMap<String, JsonValue>>,
        warnings: &mut Vec<GqlWarning>,
        fetcher: &dyn DocFetcher,
    ) -> Result<JsonValue> {
        let mut selects = parse_query_with_limits(query, variables, self.query_limits)?;
        if query.contains("@exhaustive") {
            for s in &mut selects {
                s.exhaustive = true;
            }
        }

        let mut operation_children: Vec<JsonValue> = Vec::new();
        let mut execution_success = true;
        let mut execution_errors: Vec<String> = Vec::new();

        for mut select in selects {
            if let Some(settled) = self.settled_select(&select).await? {
                select = settled;
            }
            let is_top_level_aggregate = Self::is_top_level_aggregate(&select);
            let fields = self.function_fields_of(&select).await;
            let scoped = fetcher.computing(&fields);
            let fetcher = scoped.as_deref().unwrap_or(fetcher);

            // A request that fails validation never runs, so its error is the
            // request's error, as in simple explain, not an `executionErrors` entry.
            let collection = self.validated_root_collection(&select).await?;

            match self
                .execute_validated_select_with_metrics(
                    &select,
                    collection,
                    fetcher,
                    caller_identity.clone(),
                    warnings,
                    &fields,
                )
                .await
            {
                Ok((explanation, _doc_count, _exec_count)) => {
                    // Ensure selectNode wrapper
                    let select_node_content = Self::ensure_select_node_wrapper(
                        explanation,
                        &select,
                        ExplainType::Execute,
                    );

                    if is_top_level_aggregate {
                        // Top-level aggregates use topLevelNode wrapper
                        let top_level_node = self.build_top_level_aggregate_explain(
                            &select,
                            select_node_content,
                            ExplainType::Execute,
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
                Err(e) => {
                    // Parse errors should propagate directly — in Go, GraphQL schema
                    // validation errors happen before the explain handler runs, so they
                    // are returned as top-level GQL errors, not wrapped in executionErrors.
                    if matches!(
                        &e,
                        QueryError::Parse(_)
                            | QueryError::UnknownMutationCollection(_)
                            | QueryError::UnknownField(_)
                            | QueryError::SubSelectionOnLeaf { .. }
                    ) {
                        return Err(e);
                    }
                    execution_success = false;
                    execution_errors.push(e.to_string());
                }
            }
        }

        // Go's executeAndExplainRequest calls Next() on the top-level operationNode.
        // Each Next()=true yields one query result. After all queries, Next()=false.
        // So planExecutions = number_of_queries + 1, sizeOfResult = number_of_queries.
        let num_queries = operation_children.len() as i64;
        let plan_executions = num_queries + 1;
        let size_of_result = num_queries;

        // Build explain result with operationNode and execution metrics
        let mut explain_result = Map::new();
        explain_result.insert(
            "operationNode".to_string(),
            JsonValue::Array(operation_children),
        );
        explain_result.insert(
            "executionSuccess".to_string(),
            serde_json::json!(execution_success),
        );
        explain_result.insert(
            "planExecutions".to_string(),
            serde_json::json!(plan_executions),
        );
        explain_result.insert(
            "sizeOfResult".to_string(),
            serde_json::json!(size_of_result),
        );

        if !execution_errors.is_empty() {
            explain_result.insert(
                "executionErrors".to_string(),
                serde_json::json!(execution_errors),
            );
        }

        Ok(serde_json::json!({ "explain": JsonValue::Object(explain_result) }))
    }

    /// Execute a select over `fetcher` and return its execute-explain metrics.
    pub(crate) async fn execute_select_with_metrics_on(
        &self,
        select: &Select,
        fetcher: &dyn DocFetcher,
        caller_identity: Option<Did>,
        warnings: &mut Vec<GqlWarning>,
    ) -> Result<(JsonValue, usize, u64)> {
        let collection = self.validated_root_collection(select).await?;
        let fields = self.function_fields_of(select).await;
        let scoped = fetcher.computing(&fields);
        let fetcher = scoped.as_deref().unwrap_or(fetcher);
        self.execute_validated_select_with_metrics(
            select,
            collection,
            fetcher,
            caller_identity,
            warnings,
            &fields,
        )
        .await
    }

    /// The collection a root select reads, checked as a run of the request
    /// would check it; `None` for `_commits`, which has no collection.
    async fn validated_root_collection(
        &self,
        select: &Select,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        if select.collection_name == "_commits" {
            return Ok(None);
        }
        let collection = self
            .effective_provider()
            .get_collection(&select.collection_name)
            .await?
            .ok_or_else(|| QueryError::collection_not_found(&select.collection_name))?;
        // A nested select's filter and order read their own collection, so the
        // loaded collections are needed to check them here as a run would.
        if plan::validation_needs_collections(select) {
            let collections = self.prediction_collections().await?;
            plan::validate_root_select_in(select, &collection, &collections)?;
        } else {
            plan::validate_root_select(select, &collection)?;
        }
        Ok(Some(collection))
    }

    /// Execute a select that [`Self::validated_root_collection`] accepted.
    async fn execute_validated_select_with_metrics(
        &self,
        select: &Select,
        collection: Option<Arc<CollectionVersion>>,
        fetcher: &dyn DocFetcher,
        caller_identity: Option<Did>,
        warnings: &mut Vec<GqlWarning>,
        function_fields: &crate::function_fields::FunctionFields,
    ) -> Result<(JsonValue, usize, u64)> {
        let Some(collection) = collection else {
            // Actually execute the commits query to get real metrics
            let results = self
                .execute_commits_query(select, fetcher, caller_identity)
                .await?;
            let doc_count = results.as_array().map(|a| a.len()).unwrap_or(0);

            // Build execute explain with real metrics matching Go's format:
            // dagScanNode.iterations = doc_count + 1 (includes terminal Next()=false)
            // selectNode.iterations = doc_count + 1
            // selectNode.filterMatches = doc_count
            let iterations = (doc_count as u64) + 1;
            let explanation = serde_json::json!({
                "selectNode": {
                    "filterMatches": doc_count as u64,
                    "iterations": iterations,
                    "dagScanNode": {
                        "iterations": iterations,
                    }
                }
            });
            return Ok((explanation, doc_count, 1));
        };

        // Check if we can use an index (filter-based or ordering-based)
        let can_use_filter_index = select.doc_ids.is_none()
            && select.filter.is_some()
            && !collection.indexes.is_empty()
            && fetcher.supports_index_queries()
            && select
                .filter
                .as_ref()
                .map(|f| select_best_index(f, &collection.indexes).is_some())
                .unwrap_or(false);

        // Also use index when it can provide ordering (even without a filter)
        let can_use_ordering_index = select.doc_ids.is_none()
            && select.order_by.is_some()
            && !collection.indexes.is_empty()
            && fetcher.supports_index_queries()
            && select
                .order_by
                .as_ref()
                .map(|o| {
                    collection
                        .indexes
                        .iter()
                        .any(|idx| can_be_ordered_by_index(o, idx).0)
                })
                .unwrap_or(false);

        let can_use_or_filter_index = select.doc_ids.is_none()
            && select.filter.is_some()
            && !collection.indexes.is_empty()
            && fetcher.supports_index_queries()
            && select
                .filter
                .as_ref()
                .map(|f| can_or_filter_use_index(f, &collection.indexes))
                .unwrap_or(false);

        let can_use_index =
            can_use_filter_index || can_use_ordering_index || can_use_or_filter_index;

        // Check if any aggregates reference relations (e.g., _sum(articles: {field: pages}))
        // Relation aggregates need the Planner to create TypeJoinMany nodes
        let has_relation_aggregates = select.fields.iter().any(|f| {
            if let Requestable::Aggregate(agg) = f {
                agg.targets
                    .iter()
                    .any(|t| !t.host_name.is_empty() && t.host_name != select.collection_name)
            } else {
                false
            }
        });

        // Check if this query has nested selections (relations, _group, etc.)
        // These require the Planner to construct proper join/group nodes.
        let has_nested = select
            .fields
            .iter()
            .any(|f| matches!(f, Requestable::Select(_)));

        let filter_has_relations = select
            .filter
            .as_ref()
            .map(|f| f.has_relation_filters())
            .unwrap_or(false);

        let order_has_relations = select
            .order_by
            .as_ref()
            .map(|o| o.has_relation_order())
            .unwrap_or(false);

        let has_similarity = select
            .fields
            .iter()
            .any(|f| matches!(f, Requestable::Similarity(_)));

        let has_fulltext_search = select
            .fields
            .iter()
            .any(|f| matches!(f, Requestable::FullTextSearch(_)));

        if can_use_index
            || has_relation_aggregates
            || has_nested
            || filter_has_relations
            || order_has_relations
            || has_similarity
            || has_fulltext_search
            || collection.chunk_of.is_some()
        {
            // Use Planner path for index-based queries, relation aggregates,
            // relation filters/ordering, or similarity
            let collections_map = self.collections_map().await?;
            let index_estimates = match collections_map.get(&select.collection_name) {
                Some(collection) => estimate_select(fetcher, collection, select).await?,
                None => None,
            };
            let view_orders = self
                .view_orders(&select.collection_name, &collections_map)
                .await;
            let live_views = super::super::live_views::live_views(
                fetcher,
                &select.collection_name,
                &collections_map,
            )
            .await?;
            let fetcher_arc = FetcherWrapper::new(fetcher);
            let collections: Vec<CollectionVersion> =
                collections_map.values().map(|c| (**c).clone()).collect();

            // The plan scores BM25 through these, so an explain that skipped
            // them would report a plan whose scores are all zero.
            let fts_scores = self
                .precompute_fulltext_scores(
                    select,
                    fetcher,
                    &collections_map,
                    caller_identity.as_ref(),
                )
                .await?;

            let mut planner = Planner::new(collections)
                .with_function_fields(function_fields.clone())
                .with_query_limits(self.query_limits)
                .with_fetcher(Arc::new(fetcher_arc))
                .with_acp(self.acp.clone(), caller_identity.clone())
                .with_dac_bypass(self.context().dac_bypass())
                .with_strict_access(self.context().strict_access_reads())
                .with_read_validator(self.read_validator.clone())
                .with_acp_registration_projection(self.acp_registration_projection.clone())
                .with_retry_inputs(self.retry_inputs.clone())
                .with_chunk_cut_cache(self.chunk_cuts.clone())
                .with_cutters(self.cutters.clone())
                .with_index_estimates(index_estimates)
                .with_live_views(live_views)
                .with_view_orders(view_orders);
            if !fts_scores.is_empty() {
                planner = planner.with_fts_scores(fts_scores);
            }
            if let Some(ref lens_store) = self.lens_store {
                planner = planner.with_lens_store(lens_store.clone());
            }
            let plan_result = planner.plan_request(select)?;
            warnings.extend(plan_result.warnings);
            let mut plan = plan_result.plan;

            // `plan_with_index_info` wraps a regular collection's root plan in
            // the permission filter itself; only a view's plan comes back
            // without one, so wrapping here again would check every document
            // twice, repeating the ACP lookup and the app read check with its
            // warnings.
            if collection.query.is_some() {
                let app_read = self.app_read_check(caller_identity.clone(), &collection);
                plan = PermissionFilterNode::wrap_with_projection_and_inputs(
                    plan,
                    collection
                        .policy
                        .as_ref()
                        .map(|policy| crate::plan::AcpRead {
                            acp: self.acp.clone(),
                            identity: Identity::from(caller_identity),
                            dac_bypass: self.context().dac_bypass(),
                            strict: self.context().strict_access_reads(),
                            policy_id: policy.id.clone(),
                            resource_name: policy.resource_name.clone(),
                            collection_id: collection.collection_id.clone(),
                            is_branchable: collection.is_branchable,
                        }),
                    app_read,
                    self.acp_registration_projection.clone(),
                    self.retry_inputs.clone(),
                );
            }

            // Execute the plan and count iterations
            let outcome = async {
                self.init_query_plan(plan.as_mut()).await?;
                plan.start().await?;

                // Go counts ALL next() calls (including the final false) for planExecutions
                let mut plan_executions: u64 = 0;
                let mut result_count: usize = 0;

                loop {
                    plan_executions += 1;
                    if !plan.next().await? {
                        break;
                    }
                    result_count += 1;
                }

                Ok((result_count, plan_executions))
            }
            .await;

            let (result_count, plan_executions) =
                plan_drive::close_after(plan.as_mut(), outcome).await?;

            // Use explain_execute to get metrics from each node
            let explanation = plan.explain_execute();

            Ok((explanation, result_count, plan_executions))
        } else {
            // Standard path: fetch all docs and build scan-based plan
            let mut mapping = plan::build_mapping(select, &collection)?;
            // A materialized source is converted through this mapping, and a
            // policy-gated collection's transform reads the whole stored
            // document: extend it before the rows are read.
            plan::materialized_mapping(&mut mapping, &collection, function_fields);

            // A fetcher-backed scan streams documents one at a time, so it honours
            // show_deleted, the scan filter, and a downstream limit without ever
            // materializing the collection. doc_ids fetches specific documents
            // rather than scanning, so it stays materialized.
            let source = if select.show_deleted {
                plan::ScanSource::Fetcher(Arc::new(FetcherWrapper::new(fetcher)))
            } else if let Some(ref doc_ids) = select.doc_ids {
                // Deduplicate doc_ids while preserving order (Go compatibility)
                let mut seen = RapidHashSet::new();
                let unique_ids: Vec<String> = doc_ids
                    .iter()
                    .filter(|id| seen.insert((*id).clone()))
                    .cloned()
                    .collect();
                let result = fetcher
                    .get_by_ids(&select.collection_name, &unique_ids)
                    .await?;
                plan::ScanSource::Docs(documents_to_plan_docs(&result.into_docs(), &mapping)?)
            } else {
                plan::ScanSource::Fetcher(Arc::new(FetcherWrapper::new(fetcher)))
            };

            // Build ACP filter config if collection has policy and ACP is configured
            let app_read = self.app_read_check(caller_identity.clone(), &collection);
            let acp_filter = collection.policy.as_ref().map(|policy| plan::AcpFilter {
                acp: self.acp.clone(),
                identity: Identity::from(caller_identity),
                dac_bypass: self.context().dac_bypass(),
                strict: self.context().strict_access_reads(),
                policy_id: policy.id.clone(),
                resource_name: policy.resource_name.clone(),
                retry_inputs: self.retry_inputs.clone(),
                projection: self.acp_registration_projection.clone(),
            });

            // Build the plan (ACP filter is inserted inside, after Select but before aggregates)
            let mut plan = plan::build_plan(
                select,
                source,
                mapping.clone(),
                &collection,
                plan::PlanAccess {
                    acp_filter,
                    app_read,
                    query_limits: self.query_limits,
                    function_fields,
                    computing: Some(fetcher),
                },
            )?;

            // Execute the plan and count iterations
            let outcome = async {
                self.init_query_plan(plan.as_mut()).await?;
                plan.start().await?;

                // Go counts ALL next() calls (including the final false) for planExecutions
                let mut plan_executions: u64 = 0;
                let mut result_count: usize = 0;

                loop {
                    plan_executions += 1;
                    if !plan.next().await? {
                        break;
                    }
                    result_count += 1;
                }

                Ok((result_count, plan_executions))
            }
            .await;

            let (result_count, plan_executions) =
                plan_drive::close_after(plan.as_mut(), outcome).await?;

            // Use explain_execute to get metrics from each node
            let explanation = plan.explain_execute();

            Ok((explanation, result_count, plan_executions))
        }
    }

    /// Add execution metrics to the explain output (Go format).
    /// Metrics are added to the scanNode, not the selectNode.
    #[allow(dead_code)]
    pub(crate) fn add_iterations_to_explain(
        mut explanation: JsonValue,
        iterations: u64,
        doc_fetches: usize,
        field_count: usize,
    ) -> JsonValue {
        // The explanation is { "selectNode": { "scanNode": { ... } } }
        // We need to add metrics to the scanNode
        Self::add_metrics_to_scan_node(&mut explanation, iterations, doc_fetches, field_count);
        explanation
    }

    /// Recursively find and add metrics to scanNode.
    /// If the scanNode has an indexName field, it's an index scan and gets indexFetches.
    #[allow(dead_code)]
    pub(crate) fn add_metrics_to_scan_node(
        value: &mut JsonValue,
        iterations: u64,
        doc_fetches: usize,
        field_count: usize,
    ) {
        if let Some(obj) = value.as_object_mut() {
            // Check if this object contains scanNode
            if let Some(scan_node) = obj.get_mut("scanNode") {
                if let Some(scan_obj) = scan_node.as_object_mut() {
                    scan_obj.insert("iterations".to_string(), serde_json::json!(iterations));
                    scan_obj.insert(
                        "docFetches".to_string(),
                        serde_json::json!(doc_fetches as u64),
                    );
                    // fieldFetches = number of fields per doc * number of docs fetched
                    let field_fetches = (field_count * doc_fetches) as u64;
                    scan_obj.insert("fieldFetches".to_string(), serde_json::json!(field_fetches));

                    // Go always includes this property; a scan that already
                    // counted its index lookups keeps that count.
                    if !scan_obj.contains_key("indexFetches") {
                        scan_obj.insert("indexFetches".to_string(), serde_json::json!(0u64));
                    }
                    return;
                }
            }

            // Recurse into child objects
            for (_, child) in obj.iter_mut() {
                Self::add_metrics_to_scan_node(child, iterations, doc_fetches, field_count);
            }
        }
    }
}

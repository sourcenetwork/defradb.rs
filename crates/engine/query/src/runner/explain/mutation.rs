use identity::Did;
use rapidhash::fast::RapidHashMap;
use serde_json::{Map, Value as JsonValue};
use std::sync::Arc;

use crate::error::{QueryError, Result};
use crate::mapper::{Mutation, Select};
use crate::query_parse::ExplainType;
use crate::txn::TransactionRegistry;

use super::super::plan_drive;
use super::super::{DocFetcher, QueryRunner};

impl<F: DocFetcher + 'static, R: TransactionRegistry> QueryRunner<F, R> {
    pub(crate) async fn execute_mutation_explain_on(
        &self,
        mutation_str: &str,
        caller_identity: Option<Did>,
        mutator: Option<Arc<dyn crate::mutator::DocMutator>>,
        fetcher: Option<Arc<dyn DocFetcher>>,
    ) -> Result<JsonValue> {
        use crate::query_parse::parse_mutations_with_limits;

        let mutations = parse_mutations_with_limits(mutation_str, None, self.query_limits)?;
        let mut operation_children: Vec<JsonValue> = Vec::new();
        let mut execution_errors: Vec<String> = Vec::new();
        let mut created_ids = RapidHashMap::default();

        for mutation in mutations {
            match self
                .execute_single_mutation_with_metrics_on(
                    &mutation,
                    caller_identity.clone(),
                    mutator.as_ref().or(self.mutator.as_ref()),
                    fetcher.clone().unwrap_or_else(|| self.fetcher.clone()),
                    None,
                    &mut created_ids,
                    false,
                )
                .await
            {
                Ok((mutation_explain, _doc_count, _exec_count)) => {
                    operation_children.push(mutation_explain);
                }
                Err(e) => {
                    if matches!(
                        &e,
                        QueryError::Parse(_) | QueryError::UnknownMutationCollection(_)
                    ) {
                        return Err(e);
                    }
                    execution_errors.push(e.to_string());
                }
            }
        }

        Ok(Self::mutation_explain_value(
            operation_children,
            execution_errors,
        ))
    }

    pub(crate) fn mutation_explain_value(
        operation_children: Vec<JsonValue>,
        execution_errors: Vec<String>,
    ) -> JsonValue {
        let num_mutations = operation_children.len() as u64;
        let plan_executions = num_mutations + 1;
        let size_of_result = num_mutations;
        let mut explain_result = Map::new();
        explain_result.insert(
            "operationNode".to_string(),
            JsonValue::Array(operation_children),
        );
        explain_result.insert(
            "executionSuccess".to_string(),
            serde_json::json!(execution_errors.is_empty()),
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

        serde_json::json!({ "explain": JsonValue::Object(explain_result) })
    }

    /// Execute an autocommit explained mutation as one batch attempt, so its
    /// ACP bypass and document checks use the attempt's transaction.
    pub(crate) async fn execute_mutations_explain(
        &self,
        mutations: &[Mutation],
        prepared: Option<&crate::prepared::PreparedMutations>,
        caller_identity: Option<Did>,
    ) -> Result<JsonValue> {
        let Some(mutator) = self.mutator.clone() else {
            return Err(QueryError::execution(
                "mutations require a mutator; call with_mutator() first",
            ));
        };
        if self.context().txn().is_some()
            || !prepared.is_some_and(|prepared| prepared.engine_managed_retry)
        {
            return self
                .execute_mutations_explain_direct(mutations, caller_identity, prepared)
                .await;
        }
        let Some(batch) = mutator.begin_batch().await? else {
            return self
                .execute_mutations_explain_direct(mutations, caller_identity, prepared)
                .await;
        };

        let selected = match self.context().collection_version() {
            Some(version_id) => Some(
                self.collection_provider
                    .get_collection_by_version_id(version_id)
                    .await?
                    .ok_or_else(|| {
                        QueryError::execution(format!(
                            "collection version '{version_id}' not found"
                        ))
                    })?,
            ),
            None => None,
        };
        let runner = Arc::new(self.scoped_runner(self.acp.clone()));
        let mutations = Arc::new(mutations.to_vec());
        let prepared = prepared.cloned();
        let caller_identity = caller_identity.clone();
        let acp = self.acp.clone();
        let operation: crate::mutator::MutationBatchOperation =
            Arc::new(move |batch_mutator, batch_fetcher| {
                let runner = runner.clone();
                let mutations = mutations.clone();
                let prepared = prepared.clone();
                let caller_identity = caller_identity.clone();
                let acp = acp.clone();
                let selected = selected.clone();
                Box::pin(async move {
                    if let Some(version) = selected {
                        batch_mutator.pin_collection((*version).clone())?;
                    }
                    batch_mutator.set_document_acp(acp.clone());
                    let attempt_acp = batch_fetcher.scoped_acp(acp).await?;
                    let mut batch_runner = runner.scoped_runner(attempt_acp);
                    let context = batch_runner.context().into_owned();
                    let bypass = match caller_identity.as_ref() {
                        Some(identity) if !context.dac_bypass() && !context.dac_bypass_denied() => {
                            batch_fetcher.dac_bypass(identity).await?
                        }
                        _ => false,
                    };
                    if bypass {
                        batch_runner = batch_runner.for_request(context.with_dac_bypass(true));
                    }
                    batch_runner.acp_registration_projection =
                        batch_mutator.acp_registration_projection();
                    batch_runner.retry_inputs =
                        prepared.as_ref().map(|prepared| prepared.inputs.clone());

                    let mut operation_children = Vec::new();
                    let mut created_ids = RapidHashMap::default();
                    for mutation in mutations.iter() {
                        let (mutation_explain, _, _) = batch_runner
                            .execute_single_mutation_with_metrics_on(
                                mutation,
                                caller_identity.clone(),
                                Some(&batch_mutator),
                                batch_fetcher.clone(),
                                prepared.as_ref(),
                                &mut created_ids,
                                true,
                            )
                            .await?;
                        operation_children.push(mutation_explain);
                    }
                    Ok(Self::mutation_explain_value(operation_children, Vec::new()))
                })
            });
        batch.run(operation).await
    }

    async fn execute_mutations_explain_direct(
        &self,
        mutations: &[Mutation],
        caller_identity: Option<Did>,
        prepared: Option<&crate::prepared::PreparedMutations>,
    ) -> Result<JsonValue> {
        let mut operation_children = Vec::new();
        let mut created_ids = RapidHashMap::default();
        for mutation in mutations {
            let (mutation_explain, _, _) = self
                .execute_single_mutation_with_metrics_on(
                    mutation,
                    caller_identity.clone(),
                    self.mutator.as_ref(),
                    self.fetcher.clone(),
                    prepared,
                    &mut created_ids,
                    false,
                )
                .await?;
            operation_children.push(mutation_explain);
        }
        Ok(Self::mutation_explain_value(operation_children, Vec::new()))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_single_mutation_with_metrics_on(
        &self,
        mutation: &Mutation,
        caller_identity: Option<Did>,
        mutator: Option<&Arc<dyn crate::mutator::DocMutator>>,
        fetcher: Arc<dyn DocFetcher>,
        prepared: Option<&crate::prepared::PreparedMutations>,
        created_ids: &mut RapidHashMap<String, String>,
        strict_attempt: bool,
    ) -> Result<(JsonValue, usize, u64)> {
        use crate::mapper::MutationType;

        if mutation.mutation_type == MutationType::Truncate {
            return Err(QueryError::execution(
                "truncate mutations cannot be explained",
            ));
        }

        let mut prepared_mutation =
            prepared.and_then(|prepared| prepared.mutations.get(&mutation.output_name()).cloned());
        if let Some(prepared_mutation) = &mut prepared_mutation {
            prepared_mutation.bind_created(created_ids);
        }
        let authorized = self
            .authorize_mutation(
                mutation,
                &caller_identity,
                fetcher.as_ref(),
                None,
                prepared.map(|prepared| &prepared.inputs),
                strict_attempt,
            )
            .await?;
        let collection = authorized.collection;
        let mapping = authorized.mapping;
        let resolved_doc_ids = authorized.resolved_doc_ids;
        let acp_filtered_doc_ids = authorized.acp_filtered_doc_ids;
        let bypass_expanded_targets = self.context().dac_bypass()
            && matches!(
                mutation.mutation_type,
                MutationType::Update | MutationType::Upsert
            )
            && prepared_mutation.as_ref().is_some_and(|prepared| {
                acp_filtered_doc_ids
                    .as_ref()
                    .or(resolved_doc_ids.as_ref())
                    .is_some_and(|ids| ids.iter().any(|id| !prepared.update_targets.contains(id)))
            });
        if bypass_expanded_targets {
            // Preparation ran before the attempt resolved the caller's bypass,
            // so none of the targets it saw may be used for this attempt.
            prepared_mutation = None;
        }

        let node_kind = match mutation.mutation_type {
            MutationType::Add => "addNode",
            MutationType::Update => "updateNode",
            MutationType::Delete => "deleteNode",
            MutationType::Upsert => "upsertNode",
            MutationType::Truncate => unreachable!(),
        };

        // Build a select with the mutation's filter/doc_ids for metric collection.
        // Go puts the mutation filter on the scanNode; build_plan places the filter
        // on both scanNode (for iteration/docFetch counting) and selectNode (for
        // filterMatches counting), which matches Go's behavior.
        let mut metric_select = Select::new(&mutation.collection_name);
        if let Some(ref filter) = mutation.filter {
            metric_select.filter = Some(filter.clone());
        }
        if let Some(ref doc_ids) = mutation.doc_ids {
            metric_select.doc_ids = Some(doc_ids.clone());
        }

        // Phase 1: Collect metrics BEFORE mutation (delete, update, upsert).
        // For delete: this is the only scan (single pass over original data).
        // For update/upsert: Phase 1 captures the "find + mutate" scan metrics.
        let phase1 = if mutation.mutation_type != MutationType::Add {
            Some(
                self.execute_select_with_metrics_on(
                    &metric_select,
                    fetcher.as_ref(),
                    caller_identity.clone(),
                    &mut Vec::new(),
                )
                .await?,
            )
        } else {
            None
        };

        // Execute the actual mutation
        if let Some(mutator) = mutator {
            use chrono::{FixedOffset, Utc};
            let utc_offset = FixedOffset::east_opt(0).unwrap();
            let request_time = prepared.map_or_else(
                || Utc::now().with_timezone(&utc_offset),
                |prepared| prepared.request_time,
            );

            let mut plan: Box<dyn crate::planner::PlanNode> = match mutation.mutation_type {
                MutationType::Add => {
                    let inputs = self.build_create_inputs(mutation, &collection)?;
                    Box::new(
                        crate::plan::AddNode::new(
                            &mutation.collection_name,
                            mutator.clone(),
                            mapping.clone(),
                        )
                        .with_context(self.context().into_owned())
                        .with_collection(collection.clone())
                        .with_request_time(request_time)
                        .with_inputs(inputs)
                        .with_prepared_documents(
                            prepared_mutation
                                .as_ref()
                                .map(|prepared| prepared.creates.clone()),
                        ),
                    )
                }
                MutationType::Update => {
                    let input = self.build_update_input(mutation, &collection)?;
                    let mut node = crate::plan::UpdateNode::new(
                        &mutation.collection_name,
                        mutator.clone(),
                        fetcher.clone(),
                        mapping.clone(),
                    )
                    .with_context(self.context().into_owned())
                    .with_collection(collection.clone())
                    .with_request_time(request_time)
                    .with_input(input)
                    .with_prepared_writes(
                        prepared_mutation
                            .as_ref()
                            .map(|prepared| prepared.updates.clone()),
                    )
                    .with_prepared_update_targets(
                        prepared_mutation
                            .as_ref()
                            .map(|prepared| prepared.update_targets.clone()),
                    )
                    .with_prepared_embeddings(
                        prepared_mutation
                            .as_ref()
                            .map(|prepared| prepared.embeddings.clone()),
                        prepared.map(|prepared| prepared.inputs.clone()),
                    );

                    if let Some(ref doc_ids) = acp_filtered_doc_ids {
                        node = node.with_doc_ids(doc_ids.clone());
                    } else if let Some(ref doc_ids) = resolved_doc_ids {
                        node = node.with_doc_ids(doc_ids.clone());
                    } else if let Some(ref doc_ids) = mutation.doc_ids {
                        node = node.with_doc_ids(doc_ids.clone());
                    }
                    if let Some(filter) = mutation
                        .filter
                        .as_ref()
                        .filter(|filter| !filter.has_relation_filters())
                    {
                        node = node.with_filter(filter.clone());
                    }
                    Box::new(node)
                }
                MutationType::Delete => {
                    let mut node = crate::plan::DeleteNode::new(
                        &mutation.collection_name,
                        mutator.clone(),
                        fetcher.clone(),
                        mapping.clone(),
                    )
                    .with_context(self.context().into_owned());

                    if let Some(ref doc_ids) = acp_filtered_doc_ids {
                        node = node.with_doc_ids(doc_ids.clone());
                    } else if let Some(ref doc_ids) = resolved_doc_ids {
                        node = node.with_doc_ids(doc_ids.clone());
                    } else if let Some(ref doc_ids) = mutation.doc_ids {
                        node = node.with_doc_ids(doc_ids.clone());
                    }
                    if mutation.filter.is_some()
                        && resolved_doc_ids.is_none()
                        && mutation.doc_ids.is_none()
                    {
                        node = node.with_filter(mutation.filter.clone().unwrap());
                    }
                    Box::new(node)
                }
                MutationType::Upsert => {
                    let mut node = crate::plan::UpsertNode::new(
                        &mutation.collection_name,
                        mutator.clone(),
                        mapping.clone(),
                    )
                    .with_context(self.context().into_owned())
                    .with_collection(collection.clone())
                    .with_request_time(request_time)
                    .with_prepared_writes(prepared_mutation.clone());

                    if !mutation.create_input.is_empty() {
                        let create_input = self
                            .build_upsert_input_from_map(&collection, &mutation.create_input[0])?;
                        node = node.with_create_input(create_input);
                    }
                    if !mutation.update_input.is_empty() {
                        let update_input =
                            self.build_upsert_input_from_map(&collection, &mutation.update_input)?;
                        node = node.with_update_input(update_input);
                    }
                    if let Some(ref doc_ids) = acp_filtered_doc_ids {
                        node = node.with_doc_ids(doc_ids.clone());
                    } else if let Some(ref doc_ids) = resolved_doc_ids {
                        node = node.with_doc_ids(doc_ids.clone());
                    } else if let Some(ref doc_ids) = mutation.doc_ids {
                        node = node.with_doc_ids(doc_ids.clone());
                    }
                    Box::new(node)
                }
                MutationType::Truncate => unreachable!(),
            };

            // Execute the mutation plan and retain created IDs for later mutations.
            let mut result_doc_ids = Vec::new();
            let outcome = async {
                plan.init().await?;
                plan.start().await?;
                while plan.next().await? {
                    if let Some(doc_id) = plan.value().doc_id() {
                        result_doc_ids.push(doc_id.to_string());
                    }
                }
                Ok(())
            }
            .await;

            plan_drive::close_after(plan.as_mut(), outcome).await?;
            if let Some(prepared) = prepared_mutation {
                for (created, actual) in prepared.creates.iter().zip(&result_doc_ids) {
                    if let Some(write) = created.write_preparation() {
                        created_ids.insert(
                            crate::prepared::prepared_doc_id(write).to_string(),
                            actual.clone(),
                        );
                    }
                }
            }
        }

        // Phase 2: Collect metrics AFTER mutation (create, update, upsert).
        // For create: this is the only scan (single pass over created data).
        // For update/upsert: Phase 2 captures the "return results" scan metrics.
        let phase2 = if mutation.mutation_type != MutationType::Delete {
            Some(
                self.execute_select_with_metrics_on(
                    &metric_select,
                    fetcher.as_ref(),
                    caller_identity.clone(),
                    &mut Vec::new(),
                )
                .await?,
            )
        } else {
            None
        };

        // Combine metrics from phases
        let mut combined_explain = match (&phase1, &phase2) {
            (Some((p1, _, _)), Some((p2, _, _))) => {
                // Two-pass (update/upsert): merge by summing all numeric values
                Self::merge_execute_metrics(p1, p2)
            }
            (Some((p1, _, _)), None) => p1.clone(),
            (None, Some((p2, _, _))) => p2.clone(),
            _ => unreachable!(),
        };

        // Go's upsert replaces the scanNode with a non-explainable valuesNode
        // when the filter matches (update path). When no match is found (create path),
        // the scanNode remains in the plan and appears in the explain output.
        let upsert_matched = phase1
            .as_ref()
            .map(|(_, doc_count, _)| *doc_count > 0)
            .unwrap_or(false);
        if mutation.mutation_type == MutationType::Upsert && upsert_matched {
            Self::strip_scan_node(&mut combined_explain);
        }

        // For update mutations, Go uses phase1 metrics for both outer and inner selectNode
        // (the pre-mutation scan), NOT the combined sum.
        let inner_explain = if mutation.mutation_type == MutationType::Update {
            if let Some((p1, _, _)) = &phase1 {
                p1.clone()
            } else {
                combined_explain
            }
        } else {
            combined_explain
        };

        // Wrap in selectTopNode
        let select_node_content =
            Self::ensure_select_node_wrapper(inner_explain, &metric_select, ExplainType::Execute);

        // Build mutation node
        let mut mutation_inner = serde_json::Map::new();

        // Mutation-specific fields
        match mutation.mutation_type {
            MutationType::Add => {
                let (_, _, plan_execs) = phase2.as_ref().unwrap();
                mutation_inner.insert("iterations".to_string(), serde_json::json!(*plan_execs));
            }
            MutationType::Delete => {
                let (_, _, plan_execs) = phase1.as_ref().unwrap();
                mutation_inner.insert("iterations".to_string(), serde_json::json!(*plan_execs));
            }
            MutationType::Update => {
                let (_, result_count, plan_execs) = phase1.as_ref().unwrap();
                mutation_inner.insert("iterations".to_string(), serde_json::json!(*plan_execs));
                mutation_inner.insert(
                    "updates".to_string(),
                    serde_json::json!(*result_count as u64),
                );
            }
            MutationType::Upsert => {
                // Go's upsertNode returns empty map for execute explain (no iterations)
            }
            MutationType::Truncate => unreachable!(),
        }

        mutation_inner.insert("selectTopNode".to_string(), select_node_content);

        let mutation_node = serde_json::json!({
            node_kind: mutation_inner
        });

        // Go wraps updateNode inside selectTopNode -> selectNode for execute explain too.
        // The outer selectNode gets phase1 metrics (pre-mutation scan iterations/filterMatches).
        let wrapped_node = if mutation.mutation_type == MutationType::Update {
            if let Some((p1_explain, _, p1_execs)) = &phase1 {
                let filter_matches = p1_explain
                    .as_object()
                    .and_then(|o| o.get("selectNode"))
                    .and_then(|sn| sn.as_object())
                    .and_then(|o| o.get("filterMatches"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                serde_json::json!({
                    "selectTopNode": {
                        "selectNode": {
                            "filterMatches": filter_matches,
                            "iterations": *p1_execs,
                            node_kind: mutation_inner
                        }
                    }
                })
            } else {
                mutation_node
            }
        } else {
            mutation_node
        };

        let doc_count = match (&phase1, &phase2) {
            (_, Some((_, count, _))) => *count,
            (Some((_, count, _)), None) => *count,
            _ => 0,
        };

        Ok((wrapped_node, doc_count, 1))
    }

    /// Recursively merge two execute explain JSON trees by summing numeric values.
    /// Used to combine Phase 1 and Phase 2 metrics for update/upsert mutations.
    pub(crate) fn merge_execute_metrics(phase1: &JsonValue, phase2: &JsonValue) -> JsonValue {
        match (phase1, phase2) {
            (JsonValue::Object(a), JsonValue::Object(b)) => {
                let mut merged = serde_json::Map::new();
                for (key, val_a) in a {
                    if let Some(val_b) = b.get(key) {
                        merged.insert(key.clone(), Self::merge_execute_metrics(val_a, val_b));
                    } else {
                        merged.insert(key.clone(), val_a.clone());
                    }
                }
                for (key, val_b) in b {
                    if !a.contains_key(key) {
                        merged.insert(key.clone(), val_b.clone());
                    }
                }
                JsonValue::Object(merged)
            }
            (JsonValue::Number(a), JsonValue::Number(b)) => {
                let sum = a.as_u64().unwrap_or(0) + b.as_u64().unwrap_or(0);
                serde_json::json!(sum)
            }
            _ => phase2.clone(),
        }
    }

    /// Recursively remove `scanNode` from the explain JSON tree.
    ///
    /// Go's upsert replaces the scanNode with a non-explainable valuesNode
    /// during execution, so the scanNode is absent from its explain output.
    fn strip_scan_node(value: &mut JsonValue) {
        if let Some(obj) = value.as_object_mut() {
            obj.remove("scanNode");
            for child in obj.values_mut() {
                Self::strip_scan_node(child);
            }
        }
    }

    /// Generate an explanation for a single mutation operation.
    pub(crate) async fn explain_single_mutation(
        &self,
        mutation: &Mutation,
        explain_type: ExplainType,
    ) -> Result<JsonValue> {
        use crate::mapper::MutationType;

        if mutation.mutation_type == MutationType::Truncate {
            return Err(QueryError::execution(
                "truncate mutations cannot be explained",
            ));
        }

        // Get the mutation node kind name
        let node_kind = match mutation.mutation_type {
            MutationType::Add => "addNode",
            MutationType::Update => "updateNode",
            MutationType::Delete => "deleteNode",
            MutationType::Upsert => "upsertNode",
            MutationType::Truncate => unreachable!(),
        };

        // Build the inner select plan explanation
        // Mutations in Go have: mutationNode -> selectTopNode -> selectNode -> scanNode
        let collection = self
            .effective_provider()
            .get_collection(&mutation.collection_name)
            .await?
            .ok_or_else(|| QueryError::collection_not_found(&mutation.collection_name))?;
        crate::chunk_writes::ensure_user_writable(&collection)?;

        // Build a select for the mutation's result fields, including filter and docIDs
        // These are passed through to the scanNode for proper explain output
        let mut select = Select::new(&mutation.collection_name);
        if let Some(ref filter) = mutation.filter {
            select = select.with_filter(filter.clone());
        }
        if let Some(ref doc_ids) = mutation.doc_ids {
            select = select.with_doc_ids(doc_ids.clone());
        }
        let inner_explain = self.explain_simple_select(&select, &collection, explain_type)?;

        // Build mutation-specific attributes
        let mut mutation_attrs = serde_json::Map::new();

        match mutation.mutation_type {
            MutationType::Add => {
                // input: array of input objects
                let input_array: Vec<JsonValue> = mutation
                    .create_input
                    .iter()
                    .map(|input| {
                        let mut input_obj = serde_json::Map::new();
                        for (field_name, value) in input {
                            input_obj.insert(field_name.clone(), value.clone());
                        }
                        JsonValue::Object(input_obj)
                    })
                    .collect();
                mutation_attrs.insert("input".to_string(), JsonValue::Array(input_array));
            }
            MutationType::Update => {
                // docID: array of doc IDs (or null)
                if let Some(ref doc_ids) = mutation.doc_ids {
                    mutation_attrs.insert(
                        "docID".to_string(),
                        JsonValue::Array(
                            doc_ids
                                .iter()
                                .map(|id| JsonValue::String(id.clone()))
                                .collect(),
                        ),
                    );
                } else {
                    mutation_attrs.insert("docID".to_string(), JsonValue::Null);
                }

                // filter: filter expression (or null, including empty filter)
                if let Some(ref filter) = mutation.filter {
                    let conditions = filter.conditions();
                    if conditions.is_empty() {
                        mutation_attrs.insert("filter".to_string(), JsonValue::Null);
                    } else {
                        mutation_attrs.insert("filter".to_string(), serde_json::json!(conditions));
                    }
                } else {
                    mutation_attrs.insert("filter".to_string(), JsonValue::Null);
                }

                // input: map of update values
                let mut input_obj = serde_json::Map::new();
                for (field_name, value) in &mutation.update_input {
                    input_obj.insert(field_name.clone(), value.clone());
                }
                mutation_attrs.insert("input".to_string(), JsonValue::Object(input_obj));
            }
            MutationType::Delete => {
                // docID: array of doc IDs (or null)
                if let Some(ref doc_ids) = mutation.doc_ids {
                    mutation_attrs.insert(
                        "docID".to_string(),
                        JsonValue::Array(
                            doc_ids
                                .iter()
                                .map(|id| JsonValue::String(id.clone()))
                                .collect(),
                        ),
                    );
                } else {
                    mutation_attrs.insert("docID".to_string(), JsonValue::Null);
                }

                // filter: filter expression (or null, including empty filter)
                if let Some(ref filter) = mutation.filter {
                    let conditions = filter.conditions();
                    if conditions.is_empty() {
                        mutation_attrs.insert("filter".to_string(), JsonValue::Null);
                    } else {
                        mutation_attrs.insert("filter".to_string(), serde_json::json!(conditions));
                    }
                } else {
                    mutation_attrs.insert("filter".to_string(), JsonValue::Null);
                }
            }
            MutationType::Upsert => {
                // Go format: separate add, filter, and update fields
                // add: map of fields for new document creation (Go's addInputLabel)
                if !mutation.create_input.is_empty() {
                    let mut create_obj = serde_json::Map::new();
                    for (field_name, value) in &mutation.create_input[0] {
                        create_obj.insert(field_name.clone(), value.clone());
                    }
                    mutation_attrs.insert("add".to_string(), JsonValue::Object(create_obj));
                }

                // filter: filter expression used to find existing documents
                if let Some(ref filter) = mutation.filter {
                    let conditions = filter.conditions();
                    if conditions.is_empty() {
                        mutation_attrs.insert("filter".to_string(), JsonValue::Null);
                    } else {
                        mutation_attrs.insert("filter".to_string(), serde_json::json!(conditions));
                    }
                } else {
                    mutation_attrs.insert("filter".to_string(), JsonValue::Null);
                }

                // update: map of fields for updating existing document
                if !mutation.update_input.is_empty() {
                    let mut update_obj = serde_json::Map::new();
                    for (field_name, value) in &mutation.update_input {
                        update_obj.insert(field_name.clone(), value.clone());
                    }
                    mutation_attrs.insert("update".to_string(), JsonValue::Object(update_obj));
                }
            }
            MutationType::Truncate => unreachable!(),
        }

        // Add selectTopNode containing the inner select explanation
        mutation_attrs.insert("selectTopNode".to_string(), inner_explain);

        // Wrap in the mutation node type
        let mutation_node = serde_json::json!({
            node_kind: JsonValue::Object(mutation_attrs)
        });

        // Go wraps updateNode inside selectTopNode -> selectNode because
        // the update plan reads results through a selectNode pipeline.
        // Other mutations (create, delete, upsert) are top-level operation nodes.
        if mutation.mutation_type == MutationType::Update {
            Ok(serde_json::json!({
                "selectTopNode": {
                    "selectNode": mutation_node
                }
            }))
        } else {
            Ok(mutation_node)
        }
    }
}

//! Core query routing and encrypted search.

use acp::{DocumentPermission, Identity};
use identity::Did;
use serde_json::Value as JsonValue;
use std::sync::Arc;

use crate::error::{QueryError, Result};
use crate::executor::GqlWarning;
use crate::function_fields::FunctionFields;
use crate::mapper::{Filter, Requestable, Select};
use crate::planner::index_selection::{
    can_be_ordered_by_index, can_or_filter_use_index, filtered_index_order_prefix,
};

use super::super::plan;
use super::super::version::AT_COMMIT;
use super::super::{DocFetcher, QueryRunner};

impl QueryRunner {
    /// Execute a single Select operation with a specific fetcher and identity.
    ///
    /// The select plans its indexes from the cached collections, and each index
    /// scan reads in a transaction of its own. A scan that finds a reindex owed
    /// since the plan answers [`QueryError::IndexOwed`]; the select then runs
    /// once more planned without indexes, so it scans its collections and reads
    /// what queries read. A select writes nothing, so running it again is safe.
    pub(crate) async fn execute_select_internal(
        &self,
        select: &Select,
        fetcher: &dyn DocFetcher,
        caller_identity: Option<Did>,
        warnings: &mut Vec<GqlWarning>,
        refusals: &mut Vec<QueryError>,
    ) -> Result<JsonValue> {
        let fields = self.function_fields_of(select).await;
        let scoped = fetcher.computing(&fields);
        let fetcher = scoped.as_deref().unwrap_or(fetcher);
        // Index scans can materialize all candidates before yielding a row.
        // Keep bounded reads on the streaming scan (including point reads).
        if self.context().result_memory_bytes().is_some() && fetcher.supports_index_queries() {
            let unindexed = super::super::fetcher::FetcherWrapper::without_indexes(fetcher);
            return self
                .execute_select_attempt(select, &unindexed, caller_identity, warnings, refusals)
                .await;
        }
        let warnings_before = warnings.len();
        let refusals_before = refusals.len();
        match self
            .execute_select_attempt(select, fetcher, caller_identity.clone(), warnings, refusals)
            .await
        {
            Err(QueryError::IndexOwed(collection)) => {
                tracing::debug!(%collection, "index owes a reindex since planning; scanning instead");
                warnings.truncate(warnings_before);
                refusals.truncate(refusals_before);
                let unindexed = super::super::fetcher::FetcherWrapper::without_indexes(fetcher);
                self.execute_select_attempt(select, &unindexed, caller_identity, warnings, refusals)
                    .await
            }
            outcome => outcome,
        }
    }

    /// The function fields `select` references. A view's source query is
    /// not part of the select: a select of a view also references what the
    /// view's source query names, and so on through views of views.
    pub(crate) async fn function_fields_of(&self, select: &Select) -> FunctionFields {
        let mut fields = FunctionFields::of_select(select);
        // A nested select reads its own collection, or the view it joins, with
        // the same fetcher: a field its source filter names is computed too.
        let mut pending: Vec<String> = FunctionFields::targets(select).collect();
        let mut seen = rapidhash::RapidHashSet::default();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let Ok(collection) = self.get_collection(&name).await else {
                continue;
            };
            for source in [&collection.query, &collection.downsample_source]
                .into_iter()
                .flatten()
            {
                if let Some(name) = source.query.get("Name").and_then(JsonValue::as_str) {
                    pending.push(name.to_owned());
                }
                let named = FunctionFields::of_source(&source.query);
                pending.extend(named.names().map(str::to_owned));
                fields = fields.and(named);
            }
        }
        fields
    }

    async fn execute_select_attempt(
        &self,
        select: &Select,
        fetcher: &dyn DocFetcher,
        caller_identity: Option<Did>,
        warnings: &mut Vec<GqlWarning>,
        refusals: &mut Vec<QueryError>,
    ) -> Result<JsonValue> {
        if select.collection_name == "_documentArrivals"
            || select.collection_name == "_documentUpdates"
        {
            return self
                .execute_arrivals_query(select, fetcher, caller_identity)
                .await;
        }
        if select.collection_name == "_jsonConflicts" {
            return self
                .execute_json_conflicts_query(select, fetcher, caller_identity)
                .await;
        }
        // Handle encrypted search queries (encrypted_<Collection>)
        if select.is_encrypted {
            return self.execute_encrypted_select(select, caller_identity).await;
        }

        // Handle _commits system collection specially
        if select.collection_name == "_commits" {
            return self
                .execute_commits_query(select, fetcher, caller_identity)
                .await;
        }

        let settled = self.settled_select(select).await?;
        let select = settled.as_ref().unwrap_or(select);

        // Check if _version is selected - it needs special handling since it's commit data
        // not a schema field. Extract the _version Select for later use.
        let version_selection: Option<&Select> = select.fields.iter().find_map(|f| {
            if let Requestable::Select(s) = f {
                if s.field.name == "_version" {
                    return Some(s.as_ref());
                }
            }
            None
        });

        // Handle CID-based time-travel queries
        if let Some(ref cids) = select.cid {
            if cids.is_empty() {
                self.get_collection(&select.collection_name)
                    .await?
                    .require_history(AT_COMMIT)?;
                return Ok(JsonValue::Array(vec![]));
            }
            return self
                .execute_cid_query_with_version(
                    select,
                    fetcher,
                    caller_identity,
                    version_selection,
                    refusals,
                )
                .await;
        }

        // For queries with _version, execute documents first then add version data
        if version_selection.is_some() {
            return self
                .execute_query_with_version(
                    select,
                    fetcher,
                    caller_identity,
                    version_selection,
                    warnings,
                    refusals,
                )
                .await;
        }

        // Get collection schema on-demand from provider
        let collection = self.get_collection(&select.collection_name).await?;

        plan::validate_root_select(select, &collection)?;

        if let Some(ref sagax) = self.sagax {
            if self.read_validator.is_none()
                && self.context().collection_version().is_none()
                && crate::sagax_bridge::is_sagax_eligible_collection(&collection)
            {
                let schema_committed = match &self.committed_collection_provider {
                    Some(committed) => committed
                        .get_collection(&select.collection_name)
                        .await?
                        .is_some_and(|c| Arc::ptr_eq(&c, &collection) || *c == *collection),
                    None => true,
                };
                if schema_committed {
                    if let Some(lowered) = crate::sagax_bridge::lower::lower_select(
                        select,
                        &collection,
                        sagax,
                        fetcher.supports_index_queries(),
                    )? {
                        if let Some(val) =
                            crate::sagax_bridge::exec::execute_lowered(&lowered, fetcher).await?
                        {
                            sagax.count_answered();
                            return Ok(val);
                        }
                    }
                }
            }
        }

        // Check if this query has nested selections (relations)
        let has_nested = select
            .fields
            .iter()
            .any(|f| matches!(f, Requestable::Select(_)));

        // Check if the filter references relation fields (e.g., {author: {verified: true}})
        // If so, we need to use the Planner to join the relation for filtering even if
        // the relation field is not in the selection set.
        let filter_has_relations = select
            .filter
            .as_ref()
            .map(|f| f.has_relation_filters())
            .unwrap_or(false);

        // Check if the order references relation fields (e.g., {author: {age: DESC}})
        // If so, we need to use the Planner to join the relation for ordering.
        let order_has_relations = select
            .order_by
            .as_ref()
            .map(|o| o.has_relation_order())
            .unwrap_or(false);

        // Check if this is a top-level aggregate query (e.g., { _avg(Users: {field: Age}) })
        // Top-level aggregates have: only aggregate fields, and all targets have host_name == collection_name
        let is_top_level_aggregate = !select.fields.is_empty()
            && select
                .fields
                .iter()
                .all(|f| matches!(f, Requestable::Aggregate(_)))
            && select.fields.iter().all(|f| {
                if let Requestable::Aggregate(agg) = f {
                    agg.targets
                        .iter()
                        .all(|t| t.host_name == select.collection_name)
                } else {
                    true
                }
            });

        // Check if any aggregates reference relations (e.g., _count(books: {}))
        // Relation-based aggregates have a non-empty host_name that differs from collection_name.
        // Exclude top-level aggregates where host_name == collection_name.
        let aggregates_have_relations = select.fields.iter().any(|f| {
            if let Requestable::Aggregate(agg) = f {
                agg.targets
                    .iter()
                    .any(|t| !t.host_name.is_empty() && t.host_name != select.collection_name)
            } else {
                false
            }
        });

        // Check if any aggregate targets have filters with relation conditions.
        // If so, we need the planner to join relation data before filtering.
        let aggregate_filter_has_relations = select.fields.iter().any(|f| {
            if let Requestable::Aggregate(agg) = f {
                agg.targets.iter().any(|t| {
                    t.filter
                        .as_ref()
                        .map(|f| f.has_relation_filters())
                        .unwrap_or(false)
                })
            } else {
                false
            }
        });

        // A single filtered aggregate over an indexed collection goes through
        // the planner, which can scan an index instead of the whole collection.
        let aggregate_filter_can_use_index = fetcher.supports_index_queries()
            && !collection.indexes.is_empty()
            && matches!(
                select.fields.as_slice(),
                [Requestable::Aggregate(agg)] if matches!(
                    agg.targets.as_slice(),
                    [target] if target.filter.is_some()
                        && target.limit.is_none()
                        && target.order.is_none()
                )
            );

        // A live top-level aggregate whose target filter narrows to an exact
        // `_docID` goes through the planner so `ScanNode::point_id_for` issues
        // a validated `get_by_ids` point read even when the collection has no
        // secondary indexes.
        let aggregate_filter_is_point_read = !select.show_deleted
            && matches!(
                select.fields.as_slice(),
                [Requestable::Aggregate(agg)] if matches!(
                    agg.targets.as_slice(),
                    [target] if target.limit.is_none()
                        && target.order.is_none()
                        && target.filter.as_ref().is_some_and(|tf| {
                            crate::plan::ScanNode::point_id_for(None, Some(tf)).is_some()
                        })
                )
            );

        // Handle top-level aggregates specially - return single value, not array
        if is_top_level_aggregate {
            if aggregate_filter_has_relations
                || aggregate_filter_can_use_index
                || aggregate_filter_is_point_read
                || collection.chunk_of.is_some()
            {
                // Use planner path to join relation data before filtering
                return self
                    .execute_top_level_aggregate_with_planner(
                        select,
                        fetcher,
                        caller_identity,
                        warnings,
                    )
                    .await;
            } else {
                return self
                    .execute_top_level_aggregate(select, fetcher, &collection, caller_identity)
                    .await;
            }
        }

        // Check if any secondary relation ID fields are selected (e.g., `_authorID` for a secondary `author` relation).
        // These require a TypeJoin to compute the ID via reverse lookup.
        let secondary_id_fields = select
            .fields
            .iter()
            .filter_map(|f| match f {
                Requestable::Field(field) => Some(field.name.clone()),
                _ => None,
            })
            .chain(
                select
                    .filter
                    .as_ref()
                    .map(|f| f.referenced_fields())
                    .unwrap_or_default(),
            );
        let has_secondary_relation_id = secondary_id_fields.into_iter().any(|field_name| {
            let Some(relation_name) = field_name
                .strip_prefix('_')
                .and_then(|name| name.strip_suffix("ID"))
            else {
                return false;
            };
            let Some(relation_field) = collection.field_by_name(relation_name) else {
                return false;
            };
            relation_field.kind.is_relation() && !relation_field.is_primary
        });

        // Check if an ordering-only index can be used (planner needed for IndexScanNode)
        let has_ordering_index = select.order_by.is_some()
            && fetcher.supports_index_queries()
            && !collection.indexes.is_empty()
            && select
                .order_by
                .as_ref()
                .map(|o| {
                    collection.indexes.iter().any(|idx| {
                        select.filter.as_ref().map_or_else(
                            || can_be_ordered_by_index(o, idx).0,
                            |filter| filtered_index_order_prefix(o, idx, filter).0 > 0,
                        )
                    })
                })
                .unwrap_or(false);

        // Check if an OR filter can use an index (planner needed for IndexScanNode with OrScan)
        let has_or_filter_index = select.filter.is_some()
            && fetcher.supports_index_queries()
            && !collection.indexes.is_empty()
            && select
                .filter
                .as_ref()
                .map(|f| can_or_filter_use_index(f, &collection.indexes))
                .unwrap_or(false);

        // Check if any similarity fields are present (require SimilarityNode in planner)
        let has_similarity = select
            .fields
            .iter()
            .any(|f| matches!(f, Requestable::Similarity(_)));

        // Check if any BM25 full-text search fields are present (require BM25Node in planner)
        let has_fulltext_search = select
            .fields
            .iter()
            .any(|f| matches!(f, Requestable::FullTextSearch(_)));

        // Validate similarity fields against the collection schema
        if has_similarity {
            let mut chunk_collections = None;
            for field in &select.fields {
                if let Requestable::Similarity(sim) = field {
                    let target = &sim.target_field;
                    // An embedding over a `@chunk` field lives on its chunk collection.
                    // A missing one is no match, so a plain parent field never needs it.
                    if collection.field_by_name(target).is_none() && chunk_collections.is_none() {
                        let mut found = Vec::new();
                        for name in collection.chunk_collection_names() {
                            if let Some(chunks) =
                                self.effective_provider().get_collection(&name).await?
                            {
                                found.push(chunks);
                            }
                        }
                        chunk_collections = Some(found);
                    }
                    let chunk_collections = chunk_collections.as_deref().unwrap_or_default();
                    let schema_field = collection.field_by_name(target).or_else(|| {
                        collection
                            .chunk_embedding(target, chunk_collections.iter().map(Arc::as_ref))
                            .and_then(|chunks| chunks.field_by_name(target))
                    });
                    // Check that the target field exists and is a numeric array
                    let element_kind = schema_field.and_then(|f| {
                        if let schema::FieldKind::ScalarArray(arr) = &f.kind {
                            let ek = arr.element_kind();
                            match ek {
                                schema::ScalarKind::NillableInt
                                | schema::ScalarKind::NillableFloat32
                                | schema::ScalarKind::NillableFloat64 => Some(ek),
                                _ => None,
                            }
                        } else {
                            None
                        }
                    });

                    let element_kind = match element_kind {
                        Some(ek) => ek,
                        None => {
                            return Err(QueryError::execution(format!(
                                "Unknown argument \"{}\" on field \"SIMILARITY\" of type \"{}\".",
                                target, collection.name
                            )));
                        }
                    };

                    // For Int fields, validate that vector values are integers
                    if element_kind == schema::ScalarKind::NillableInt {
                        let non_int_values: Vec<String> = sim
                            .vector
                            .iter()
                            .filter(|v| v.fract() != 0.0)
                            .map(|v| format!("{}", v))
                            .collect();
                        if !non_int_values.is_empty() {
                            let vector_repr = format!(
                                "[{}]",
                                sim.vector
                                    .iter()
                                    .map(|v| format!("{}", v))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            );
                            let mut msg = format!(
                                "Argument \"{}\" has invalid value {{vector: {}}}.",
                                target, vector_repr
                            );
                            for v in &non_int_values {
                                msg.push_str(&format!(
                                    "\nIn field \"vector\": In element #1: Expected type \"Int\", found {}.",
                                    v
                                ));
                            }
                            return Err(QueryError::execution(msg));
                        }
                    }
                }
            }
        }

        // Views must always use the planner because they don't store data directly -
        // the planner creates a ViewNode that executes the underlying query.
        let is_view = collection.query.is_some();

        // Use Planner if there are nested selections, filter through relations,
        // order through relations, aggregates on relations, aggregate filters with relations,
        // secondary relation ID fields, similarity computations, when an index can provide
        // ordering, or when querying a view
        let needs_planner = is_view
            || has_nested
            || filter_has_relations
            || order_has_relations
            || aggregates_have_relations
            || aggregate_filter_has_relations
            || has_secondary_relation_id
            || has_ordering_index
            || has_or_filter_index
            || has_similarity
            || has_fulltext_search
            // Only the planner can check a `@chunk` chunk against its parent,
            // through its shared fetcher.
            || collection.chunk_of.is_some()
            // Cursor queries must go through the planner so CursorNode wraps the top.
            || select.is_cursor;

        if needs_planner {
            // Use the Planner for queries with nested selections (joins) or relation filters.
            self.execute_nested_select_with_planner(
                select,
                fetcher,
                caller_identity,
                warnings,
                refusals,
            )
            .await
        } else {
            // Use the optimized path for simple queries
            let fields = self.function_fields_of(select).await;
            self.execute_simple_select(
                select,
                fetcher,
                &collection,
                caller_identity,
                &fields,
                refusals,
            )
            .await
        }
    }

    /// The SE transport that answers `encrypted_<collection>`. Go only generates
    /// that field when searchable encryption is enabled; here that is a wired
    /// SE transport, so without one the field does not exist.
    pub(crate) fn encrypted_search_transport(
        &self,
        collection: &str,
    ) -> Result<std::sync::Arc<dyn super::super::SeQueryTransport>> {
        self.se_transport.clone().ok_or_else(|| {
            QueryError::execution(format!(
                "Cannot query field \"encrypted_{collection}\" on type \"Query\"."
            ))
        })
    }

    /// Execute an encrypted search query (`encrypted_<Collection>`).
    ///
    /// Validates encrypted index exists, fans the `_eq` filter conditions out to
    /// replicators, filters through ACP, and returns Go-compatible `[{"docIDs": [...]}]` format.
    async fn execute_encrypted_select(
        &self,
        select: &Select,
        caller_identity: Option<Did>,
    ) -> Result<JsonValue> {
        let transport = self.encrypted_search_transport(&select.collection_name)?;

        // Get collection to check for encrypted indexes
        let collection = self.get_collection(&select.collection_name).await?;

        // Validate collection has encrypted indexes (Go-compatible error)
        if collection.encrypted_indexes.is_empty() {
            return Err(QueryError::execution(format!(
                "Cannot query field \"encrypted_{}\" on type \"Query\".",
                collection.name
            )));
        }

        // Extract filtered field names and validate they have encrypted indexes
        if let Some(ref filter) = select.filter {
            let filtered_fields = filter.referenced_fields();
            for field_name in &filtered_fields {
                let has_index = collection
                    .encrypted_indexes
                    .iter()
                    .any(|idx| idx.field_name == *field_name);
                if !has_index {
                    return Err(QueryError::execution(
                        "Argument \"filter\" has invalid value".to_string(),
                    ));
                }
            }
        }

        // Remote-only SE path (Go semantics): fan the search tags out to
        // replicators. The querying node is the document owner; replicators serve
        // docIDs from the artifacts the owner pushed. Zero replicators yields empty.
        let eq_conditions = select
            .filter
            .as_ref()
            .map(Self::extract_eq_conditions)
            .unwrap_or_default();

        let ids = super::super::se_transport::query_with_prepared_inputs(
            transport.as_ref(),
            self.retry_inputs.as_ref(),
            super::super::se_transport::PreparedEncryptedSearch {
                collection_id: collection.collection_id.clone(),
                eq_conditions,
                caller_identity: caller_identity.as_ref().map(ToString::to_string),
            },
        )
        .await?;

        let filtered_ids = self
            .filter_ids_by_acp(&ids, &collection, caller_identity.clone())
            .await?;
        let filtered_ids = self
            .app_readable_ids(caller_identity.as_ref(), &collection, filtered_ids)
            .await?;

        Ok(serde_json::json!([{"docIDs": filtered_ids}]))
    }

    /// Extract `(field, value)` equality conditions from an `encrypted_*`
    /// filter. SE supports only top-level `{field: {_eq: value}}` conditions
    /// (Go's `QueryDocIDsByValues` likewise builds one tag per field/value).
    /// Non-`_eq` operators and nested/logical conditions are skipped.
    fn extract_eq_conditions(filter: &Filter) -> Vec<(String, JsonValue)> {
        let mut pairs = Vec::new();
        for (field, value) in filter.conditions() {
            if let Some(ops) = value.as_object() {
                if let Some(eq_value) = ops.get("_eq") {
                    pairs.push((field.clone(), eq_value.clone()));
                }
            }
        }
        pairs
    }

    /// Filter document IDs through ACP, removing those the caller cannot read.
    ///
    /// If no ACP is configured or the collection has no policy, all IDs pass through.
    /// Fail-closed: any ACP check error results in the document being excluded.
    async fn filter_ids_by_acp(
        &self,
        doc_ids: &[String],
        collection: &schema::CollectionVersion,
        caller_identity: Option<Did>,
    ) -> Result<Vec<String>> {
        let policy = match &collection.policy {
            Some(policy) => policy,
            None => return Ok(doc_ids.to_vec()),
        };

        let identity = Identity::from(caller_identity);
        let mut allowed = Vec::with_capacity(doc_ids.len());

        for doc_id in doc_ids {
            let has_access = self
                .check_doc_access_for_read(
                    &identity,
                    DocumentPermission::Read,
                    &policy.id,
                    &policy.resource_name,
                    doc_id,
                )
                .await
                .map_err(|e| {
                    tracing::warn!(
                        doc_id = %doc_id,
                        error = %e,
                        "ACP check failed for encrypted search result, denying access"
                    );
                    e
                })?;

            if has_access {
                allowed.push(doc_id.clone());
            }
        }

        Ok(allowed)
    }
}

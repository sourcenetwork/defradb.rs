//! Query planner implementation
//!
//! Converts Select operations into executable plan trees.

mod chunk_scope;
mod cursor;
mod filter_prep;
mod groupby;
mod grouped_similarity;
mod index_methods;
mod ordering_only;
mod scan_setup;
pub(crate) mod se_detection;

pub(in crate::planner) use cursor::expand_cursor_plan;

#[cfg(test)]
mod tests;

use rapidhash::{HashMapExt, RapidHashMap};
use std::sync::Arc;

use acp::DocumentACP;
use identity::Did;
use schema::CollectionVersion;
use tracing::{debug, instrument};

use crate::error::{QueryError, Result};
use crate::executor::GqlWarning;
use crate::fetcher::DocFetcher;
use crate::limits::QueryLimits;
use crate::mapper::{Requestable, Select};
use crate::plan::{IndexScanNode, PermissionFilterNode, SEFilterNode, ScanNode, SelectNode};
use crate::planner::index_selection::{IndexScanParams, SelectEstimates};
use crate::planner::vector_routing;
use crate::planner::PlanNode;
use crate::planner::ViewOrders;

/// Maximum allowed nesting depth for nested queries (0-indexed).
/// A depth of 0 is the root query, depth 1 is the first nested level, etc.
/// With MAX_NESTING_DEPTH = 10, queries can nest up to 11 levels deep (depths 0-10).
/// Prevents stack overflow from deeply nested or circular query structures.
pub(super) const MAX_NESTING_DEPTH: usize = 10;

/// Result of planning a query, containing both the plan and optional index scan info.
pub struct PlanResult {
    /// The execution plan
    pub plan: Box<dyn PlanNode>,
    /// Index scan parameters if an index will be used
    pub index_scan: Option<IndexScanParams>,
    /// Fields added to child mappings only for ordering (not selected by user).
    /// Each entry is (parent_relation_field_name, child_field_name).
    /// These fields appear in the document but should be stripped from output.
    pub ordering_only_fields: Vec<(String, String)>,
    /// Internal render keys for aggregate relation data when there's a collision
    /// with a relation selection (e.g., both `_count(published: {})` and `published(limit: 2)`).
    /// Maps: aggregate_output_name -> (relation_field_name, internal_key)
    pub aggregate_internal_keys: RapidHashMap<String, (String, String)>,
    /// Warnings raised while planning, for the response's `extensions` member.
    pub warnings: Vec<GqlWarning>,
}

impl PlanResult {
    /// Check if this plan uses an index scan
    pub fn uses_index(&self) -> bool {
        self.index_scan.is_some()
    }
}

/// Query planner that builds execution plans from Select operations.
///
/// The planner can optionally be configured with a `DocFetcher` to enable
/// ScanNodes to load their own data during execution. Without a fetcher,
/// ScanNodes must have their data pre-loaded via `with_docs()`.
pub struct Planner {
    /// Available collection schemas by name
    pub(super) collections: RapidHashMap<String, Arc<CollectionVersion>>,
    /// Available collection schemas by CollectionID (CID)
    /// This is needed because FieldKind::Relation stores the CollectionID, not the name
    pub(super) collections_by_id: RapidHashMap<String, Arc<CollectionVersion>>,
    /// Optional fetcher for ScanNodes to load data on-demand
    pub(super) fetcher: Option<Arc<dyn DocFetcher>>,
    /// Cut hashes shared by the query runners of this node.
    pub(super) chunk_cuts: Option<Arc<crate::plan::ChunkCutCache>>,
    /// The `@chunk` cutters of this node. The default holds the text cutter alone.
    pub(super) cutters: chunk_split::split::Cutters,
    /// Optional lens transform store for view queries with transforms
    pub(crate) lens_store: Option<Arc<dyn lens::TransformStore>>,
    /// A view's outputs carry their source document as their `_docID`.
    pub(crate) view_sources: bool,
    /// How the views the request reads order their documents
    /// ([`Planner::with_view_orders`]).
    pub(crate) view_orders: ViewOrders,
    /// The stored views that run live now, by root ID
    /// ([`DocFetcher::view_runs_live`]).
    pub(super) live_views: rapidhash::RapidHashSet<u32>,
    /// Optional ACP for permission filtering in plans
    acp: Option<Arc<dyn DocumentACP>>,
    pub(super) acp_registration_projection: Option<Arc<crate::txn::AcpRegistrationProjection>>,
    /// Identity for ACP permission checks
    identity_did: Option<Did>,
    /// The request's DAC bypass (`RequestContext::dac_bypass`); that of
    /// `RequestContext::ambient` until `with_dac_bypass` sets it
    dac_bypass: bool,
    /// The request's strict access reads
    /// (`RequestContext::strict_access_reads`); off until
    /// `with_strict_access` sets it
    strict_access: bool,
    /// App read validator, applied after ACP
    pub(super) retry_inputs: Option<crate::prepared::PreparedInputMemo>,
    read_validator: Option<Arc<dyn crate::access_hooks::ReadValidator>>,
    /// Pre-computed FTS scores: output_name → (doc_id → score)
    pub(crate) fts_scores: RapidHashMap<String, RapidHashMap<String, f64>>,
    /// Query parsing and filter evaluation guardrails.
    pub(crate) query_limits: QueryLimits,
    /// Pre-computed index entry counts for the root select's filter.
    pub(crate) index_estimates: Option<SelectEstimates>,
    /// The function fields the request computes. On a policy-gated collection
    /// a condition on one is applied above the permission filter, once the
    /// field is computed for a document the caller may read.
    pub(crate) function_fields: crate::function_fields::FunctionFields,
}

impl Planner {
    pub fn fts_score_key(scope_path: &[String], output_name: &str) -> String {
        if scope_path.is_empty() {
            output_name.to_string()
        } else {
            format!("{}::{}", scope_path.join("."), output_name)
        }
    }

    /// Create a new planner with the given collection schemas.
    pub fn new(collections: Vec<CollectionVersion>) -> Self {
        let collections: RapidHashMap<String, Arc<CollectionVersion>> = collections
            .into_iter()
            .map(|c| (c.name.clone(), Arc::new(c)))
            .collect();
        // Build a second map by CollectionID and VersionID for relation field resolution.
        // FieldKind::Relation stores the schema version CID (version_id), so we need
        // to look up by both collection_id and version_id.
        let mut collections_by_id: RapidHashMap<String, Arc<CollectionVersion>> =
            RapidHashMap::new();
        for c in collections.values() {
            if !c.collection_id.is_empty() {
                collections_by_id.insert(c.collection_id.clone(), c.clone());
            }
            if !c.version_id.is_empty() {
                collections_by_id.insert(c.version_id.clone(), c.clone());
            }
        }
        Self {
            collections,
            collections_by_id,
            fetcher: None,
            chunk_cuts: None,
            cutters: Default::default(),
            lens_store: None,
            view_sources: false,
            view_orders: ViewOrders::default(),
            live_views: Default::default(),
            acp: None,
            acp_registration_projection: None,
            identity_did: None,
            dac_bypass: defra_core::RequestContext::ambient().dac_bypass(),
            strict_access: false,
            read_validator: None,
            retry_inputs: None,
            fts_scores: RapidHashMap::new(),
            query_limits: QueryLimits::default(),
            index_estimates: None,
            function_fields: crate::function_fields::FunctionFields::None,
        }
    }

    /// Set a document fetcher for on-demand data loading.
    ///
    /// When set, ScanNodes created by this planner will stream documents
    /// from the fetcher if no docs are pre-loaded.
    pub fn with_fetcher(mut self, fetcher: Arc<dyn DocFetcher>) -> Self {
        self.fetcher = Some(fetcher);
        self
    }

    /// Set the function fields the request computes.
    pub fn with_function_fields(mut self, fields: crate::function_fields::FunctionFields) -> Self {
        self.function_fields = fields;
        self
    }

    pub(crate) fn with_chunk_cut_cache(mut self, cuts: Arc<crate::plan::ChunkCutCache>) -> Self {
        self.chunk_cuts = Some(cuts);
        self
    }

    pub(crate) fn with_cutters(mut self, cutters: chunk_split::split::Cutters) -> Self {
        self.cutters = cutters;
        self
    }

    /// Set a lens transform store for view queries with transforms.
    pub fn with_lens_store(mut self, store: Arc<dyn lens::TransformStore>) -> Self {
        self.lens_store = Some(store);
        self
    }

    /// Makes a view's outputs carry the source document each came from as
    /// their `_docID` (`QueryRunner::with_view_sources`).
    pub fn with_view_sources(mut self) -> Self {
        self.view_sources = true;
        self
    }

    /// Orders the documents of the views the request reads as `orders` says;
    /// a view it does not name is All scope (`QueryRunner::view_orders`).
    pub(crate) fn with_view_orders(mut self, orders: ViewOrders) -> Self {
        self.view_orders = orders;
        self
    }

    /// The stored views that run live now, by root ID
    /// (`runner::live_views::live_views`).
    pub(crate) fn with_live_views(mut self, views: rapidhash::RapidHashSet<u32>) -> Self {
        self.live_views = views;
        self
    }

    /// Set pre-computed FTS scores for BM25 nodes.
    pub fn with_fts_scores(
        mut self,
        scores: RapidHashMap<String, RapidHashMap<String, f64>>,
    ) -> Self {
        self.fts_scores = scores;
        self
    }

    /// Set pre-computed index entry counts so index selection prefers selective indexes.
    pub fn with_index_estimates(mut self, estimates: Option<SelectEstimates>) -> Self {
        self.index_estimates = estimates;
        self
    }

    /// Set query parsing and filter evaluation limits.
    pub fn with_query_limits(mut self, limits: QueryLimits) -> Self {
        self.query_limits = limits;
        self
    }

    /// Set ACP and identity for permission filtering in plans.
    pub fn with_acp(mut self, acp: Arc<dyn DocumentACP>, identity_did: Option<Did>) -> Self {
        self.acp = Some(acp);
        self.identity_did = identity_did;
        self
    }

    /// Set the request's DAC bypass for permission filtering in plans.
    pub fn with_dac_bypass(mut self, dac_bypass: bool) -> Self {
        self.dac_bypass = dac_bypass;
        self
    }

    /// Set the request's strict access reads for permission filtering in
    /// plans.
    pub fn with_strict_access(mut self, strict: bool) -> Self {
        self.strict_access = strict;
        self
    }

    pub fn with_acp_registration_projection(
        mut self,
        projection: Option<Arc<crate::txn::AcpRegistrationProjection>>,
    ) -> Self {
        self.acp_registration_projection = projection;
        self
    }

    pub fn with_read_validator(
        mut self,
        validator: Option<Arc<dyn crate::access_hooks::ReadValidator>>,
    ) -> Self {
        self.read_validator = validator;
        self
    }

    pub(crate) fn with_retry_inputs(
        mut self,
        inputs: Option<crate::prepared::PreparedInputMemo>,
    ) -> Self {
        self.retry_inputs = inputs;
        self
    }

    /// Whether an app read validator hides rows of `collection`.
    pub(super) fn app_gates_reads(&self, collection: &CollectionVersion) -> bool {
        self.read_validator
            .as_ref()
            .is_some_and(|validator| validator.governs(collection))
    }

    pub(super) fn acp_read(&self, collection: &CollectionVersion) -> Option<crate::plan::AcpRead> {
        crate::plan::AcpRead::bind(
            self.acp.as_ref()?,
            self.identity_did.clone(),
            self.dac_bypass,
            self.strict_access,
            collection,
        )
    }

    pub(super) fn app_read(
        &self,
        collection: &CollectionVersion,
    ) -> Option<crate::access_hooks::AppReadCheck> {
        crate::access_hooks::AppReadCheck::bind(
            self.read_validator.as_ref(),
            self.identity_did.clone(),
            collection,
        )
        .map(|check| check.with_retry_inputs(self.retry_inputs.clone()))
    }

    /// Wraps a plan in a permission filter when the collection has an ACP policy
    /// or an app read validator, or is a `@chunk` collection.
    pub(super) fn maybe_wrap_with_acp_filter(
        &self,
        plan: Box<dyn PlanNode>,
        collection: &CollectionVersion,
        accepted: Option<vector_routing::AcceptedRows>,
    ) -> Box<dyn PlanNode> {
        self.wrap_reporting_gate(plan, collection, None, accepted).0
    }

    /// The function fields of `collection` the request references, computed on
    /// rows laid out by `mapping` once the caller is admitted to them. `None`
    /// when the collection has no policy, since its reads compute their own
    /// fields, or when the request references none it declares.
    pub(super) fn admitted_function_fields(
        &self,
        collection: &CollectionVersion,
        mapping: &crate::document::DocumentMapping,
    ) -> Option<crate::plan::AuthorizedFunctionFieldsHandle> {
        let fields = self.gated_function_fields(collection)?;
        let fetcher = self.fetcher.clone()?;
        Some(crate::plan::AuthorizedFunctionFieldsHandle::new(
            crate::plan::AuthorizedFunctionFields::new(
                fetcher,
                fields,
                collection.clone(),
                mapping.clone(),
            ),
        ))
    }

    /// The function fields of a `@policy` collection the request references.
    pub(super) fn gated_function_fields(
        &self,
        collection: &CollectionVersion,
    ) -> Option<crate::function_fields::FunctionFields> {
        collection.policy.as_ref()?;
        let fields = crate::plan::declared_function_fields(collection, &self.function_fields);
        let references_any = fields.names().next().is_some();
        references_any.then_some(fields)
    }

    /// Give the mapping of a related collection's scan the stored fields its
    /// function fields are computed from, when the read check computes them.
    pub(super) fn extend_related_mapping(
        &self,
        mapping: &mut crate::document::DocumentMapping,
        collection: &CollectionVersion,
    ) {
        if self.gated_function_fields(collection).is_some() {
            crate::plan::extend_function_field_mapping(mapping, collection, None);
        }
    }

    /// [`Self::maybe_wrap_with_acp_filter`] for the rows of a relation that a
    /// filter or an aggregate reads: the check also computes the function
    /// fields the request references, so a condition on one decides on its
    /// value and a row the reader cannot read is never transformed.
    pub(super) fn wrap_related_with_acp_filter(
        &self,
        plan: Box<dyn PlanNode>,
        collection: &CollectionVersion,
    ) -> Box<dyn PlanNode> {
        let computing = self.admitted_function_fields(collection, plan.document_map());
        self.wrap_reporting_gate(plan, collection, computing, None)
            .0
    }

    /// [`Self::maybe_wrap_with_acp_filter`], and whether it wrapped: whether
    /// some rows of `collection` are hidden from this reader.
    pub(super) fn wrap_reporting_gate(
        &self,
        plan: Box<dyn PlanNode>,
        collection: &CollectionVersion,
        fields: Option<crate::plan::AuthorizedFunctionFieldsHandle>,
        accepted: Option<vector_routing::AcceptedRows>,
    ) -> (Box<dyn PlanNode>, bool) {
        if let Some(check) = self.chunk_read_check(collection) {
            return (Box::new(PermissionFilterNode::inherited(plan, check)), true);
        }
        let acp = self.acp_read(collection);
        let app = self.app_read(collection);
        let gated = acp.is_some() || app.is_some();
        let plan = PermissionFilterNode::wrap_computing(
            plan,
            acp,
            app,
            self.acp_registration_projection.clone(),
            self.retry_inputs.clone(),
            fields,
            accepted,
        );
        (plan, gated)
    }

    /// Get a collection by name or CollectionID.
    ///
    /// Relation fields store the CollectionID (CID) in their Kind, but we need
    /// the collection to resolve the relation. This method tries both lookups:
    /// 1. First by name (for Named kind fields and root queries)
    /// 2. Then by CollectionID (for Relation kind fields)
    pub(crate) fn get_collection(&self, name_or_id: &str) -> Option<Arc<CollectionVersion>> {
        self.collections
            .get(name_or_id)
            .or_else(|| self.collections_by_id.get(name_or_id))
            .cloned()
    }

    /// Build an execution plan from a Select operation.
    ///
    /// This method returns only the plan for backwards compatibility.
    /// Use `plan_with_index_info` to also get index scan information.
    pub fn plan(&self, select: &Select) -> Result<Box<dyn PlanNode>> {
        Ok(self.plan_with_index_info(select)?.plan)
    }

    /// Build an execution plan with index scan information.
    ///
    /// Returns a `PlanResult` containing both the plan and optional `IndexScanParams`
    /// when an index can be used to optimize the query.
    #[instrument(
        name = "query.plan",
        skip(self, select),
        fields(collection = %select.collection_name)
    )]
    pub fn plan_with_index_info(&self, select: &Select) -> Result<PlanResult> {
        let collection = self
            .collections
            .get(&select.collection_name)
            .ok_or_else(|| QueryError::collection_not_found(&select.collection_name))?
            .clone();

        let settled = crate::blob_select::settled(select, &collection, self);
        let select = settled.as_ref().unwrap_or(select);
        if let Some(ref query_source) = collection.query {
            return self.plan_view(select, &collection, query_source, false);
        }

        if let Some(plan) = self.plan_grouped_similarity(select, &collection)? {
            return Ok(plan);
        }

        // On a policy-gated collection a condition on a function field decides
        // on a value computed from a document nobody may read yet, so the
        // planner works from the conditions on stored fields alone and the
        // rest is applied above the permission filter, which computes the
        // field. Only a request that computes a field the collection declares
        // defers anything: another collection keeps its plan as it was.
        let gated_fields =
            crate::plan::declared_function_fields(&collection, &self.function_fields);
        let gated = collection.policy.is_some()
            && self.fetcher.is_some()
            && gated_fields.names().next().is_some();
        let (plan_select, deferred_function_filter) = if gated {
            let aliases = crate::runner::plan::selected_aliases(select);
            let (stored, computed) =
                crate::runner::plan::split_function_field_filter_parts_with_aliases(
                    select.filter.as_ref(),
                    &gated_fields,
                    Some(&aliases),
                );
            let mut scoped = select.clone();
            scoped.filter = stored;
            (scoped, computed)
        } else {
            (select.clone(), None)
        };
        // Joins and mappings are planned from the whole filter: a condition
        // that waits for the computation still needs the relation it reads,
        // and the row it decides on still needs its column. Only the scan's
        // own predicate is narrowed to the stored fields.
        let scan_setup = self.build_scan_setup(select, &collection)?;
        let mut scan_mapping = scan_setup.scan_mapping;
        // The scan must carry every stored field the transform reads, and a
        // field added without a render key never reaches the response.
        if gated {
            crate::plan::extend_function_field_mapping(&mut scan_mapping, &collection, None);
        }
        let function_field_mapping = scan_mapping.clone();
        let select = &plan_select;
        let needs_joins = scan_setup.needs_joins;
        let filter_relation_fields = scan_setup.filter_relation_fields;
        let filter_has_relations = scan_setup.filter_has_relations;
        let ordering_only_fields = scan_setup.ordering_only_fields;

        // Collect aggregate and similarity output names to detect _alias conditions
        // that should be deferred
        let mut computed_field_names: Vec<&str> = select
            .fields
            .iter()
            .filter_map(|f| match f {
                Requestable::Aggregate(agg) => Some(agg.output_name()),
                Requestable::Similarity(sim) => Some(sim.output_name()),
                Requestable::FullTextSearch(fts) => Some(fts.output_name()),
                _ => None,
            })
            .collect();
        // Deduplicate (in case of name collisions)
        computed_field_names.sort_unstable();
        computed_field_names.dedup();

        // Prepare filter components: scalar, relation, plan-level, complexity flag
        let filter_parts = self.prepare_filter(select, &collection, &computed_field_names)?;
        // A function-field condition decides on a value computed above the
        // permission filter, so the scan, and the index it picks, work from
        // the stored conditions alone.
        let scalar_filter = match (
            deferred_function_filter.as_ref(),
            filter_parts.scalar_filter,
        ) {
            (Some(_), Some(prepared)) => {
                let aliases = crate::runner::plan::selected_aliases(select);
                crate::runner::plan::split_function_field_filter_parts_with_aliases(
                    Some(&prepared),
                    &gated_fields,
                    Some(&aliases),
                )
                .0
            }
            (Some(_), None) => None,
            (None, prepared) => prepared,
        };
        let relation_filter = filter_parts.relation_filter;
        let filter_for_relation_paths = filter_parts.filter_for_relation_paths;
        let filter_for_plan = filter_parts.filter_for_plan;
        let is_complex_filter = filter_parts.is_complex_filter;

        // A routable similarity query is answered by its vector index, which is
        // the only index that can serve the `ORDER BY similarity` and the limit
        // together. A scalar index would narrow the filter and then leave every
        // matching document to be scored, so resolving this first and suppressing
        // scalar selection keeps the choice deterministic rather than dependent
        // on which indexes a collection happens to carry.
        //
        // A row rejected above the scan is invisible to it, so these shapes take
        // the exhaustive path, which scores every matching document and is
        // therefore always right. A non-empty scalar filter can change the
        // candidate set before the similarity order, so it takes the exhaustive
        // path; an empty filter selects every row and keeps vector routing.
        // A passage search checks every chunk in its scan, so read rules drop
        // none above it; it keeps routing.
        let rows_rejected_above_the_scan = filter_has_relations
            || deferred_function_filter.is_some()
            || is_complex_filter
            || select.group_by.is_some()
            // prepare_filter removes computed aliases before classifying the filter.
            || select.filter.as_ref().is_some_and(|filter| filter.waits_for_scores())
            || (collection.chunk_of.is_some() && select.doc_ids.is_some())
            || self.chunks_gate_reads(&collection);

        // A document policy or an app read check above the scan drops rows the
        // scan cannot see, but unlike the shapes above it only drops them: it
        // does not change which documents qualify or how they rank. So a
        // protected collection still routes, and the routed scan fills a page
        // of rows this check let through, widening the index search and finally
        // reading the collection when it cannot. The check reports what it let
        // through to [`vector_routing::AcceptedRows`], which the scan reads;
        // without this the scan would stop at `k` emitted candidates and return
        // a short page whenever some of them were hidden.
        let read_gated = collection.chunk_of.is_none()
            && ((self.acp.is_some() && collection.policy.is_some())
                || self.app_gates_reads(&collection));

        // A chunked similarity ranks parents by the chunks the index returned
        // and counts its page in parents, before the read check above it runs.
        // That page cannot be widened from here, so a protected collection
        // keeps the exhaustive path for it.
        let gated_chunk_rank = read_gated
            && select.fields.iter().any(|field| {
                matches!(field, Requestable::Similarity(similarity)
                    if self.chunk_target(&collection, similarity).is_some())
            });

        let mut warnings: Vec<GqlWarning> = Vec::new();

        let sim_query = vector_routing::similarity_query(select);
        let route_indexes = self.similarity_route_indexes(select, &collection);
        let warning_field =
            vector_routing::first_indexed_similarity(&sim_query.similarities, &route_indexes);

        let vector_route = if let Some(ref fetcher) = self.fetcher {
            let filter_has_conditions = select
                .filter
                .as_ref()
                .is_some_and(|filter| !filter.conditions().is_empty());
            if rows_rejected_above_the_scan || gated_chunk_rank || filter_has_conditions {
                if let Some(field) = warning_field {
                    warnings.push(vector_routing::vector_index_unused_warning_for_filter(
                        field,
                    ));
                }
                None
            } else if !fetcher.supports_vector_search() {
                if let Some(field) = warning_field {
                    warnings.push(
                        vector_routing::vector_index_unused_warning_for_unsupported_fetcher(field),
                    );
                }
                None
            } else {
                match vector_routing::route_raw(&sim_query, &route_indexes) {
                    Ok(route) => Some(route),
                    Err(reason) => {
                        debug!(
                            collection = %select.collection_name,
                            ?reason,
                            "vector routing declined"
                        );
                        if let Some(field) = warning_field {
                            if let Some(warning) =
                                vector_routing::vector_index_unused_warning(&reason, field)
                            {
                                warnings.push(warning);
                            }
                        }
                        None
                    }
                }
            }
        } else {
            None
        };

        // Check if an index can be used for the filter or ordering.
        // Index selection works for both pre-loaded docs and fetcher-based loading.
        // An exact ID bounds the source to one document. A scope-field index
        // must not turn that read back into a scan of every document it owns.
        let point_id = ScanNode::point_id_for(select.doc_ids.as_deref(), select.filter.as_ref());
        let point_read = !select.show_deleted && point_id.is_some();
        let (mut index_scan, index_provides_ordering) = if vector_route.is_some() || point_read {
            (None, false)
        } else if let Some(ref fetcher) = self.fetcher {
            // Only use index if fetcher supports index queries
            if fetcher.supports_index_queries() {
                self.try_select_index(select, &collection)
                    .map(|(p, o)| (Some(p), o))
                    .unwrap_or((None, false))
            } else {
                if select.filter.is_some() && !collection.indexes.is_empty() {
                    debug!(
                        collection = %select.collection_name,
                        available_indexes = collection.indexes.len(),
                        "Index selection disabled - fetcher does not support index queries"
                    );
                }
                (None, false)
            }
        } else {
            self.try_select_index(select, &collection)
                .map(|(p, o)| (Some(p), o))
                .unwrap_or((None, false))
        };

        if deferred_function_filter.is_some() {
            if let Some(params) = &mut index_scan {
                params.limit = None;
                params.offset = 0;
            }
        }

        // Build the plan tree bottom-up:
        // ScanNode/IndexScanNode -> SelectNode (scalar filter) -> JoinNodes -> SelectNode (complex filter) -> LimitNode
        //
        // Filter handling depends on complexity:
        // - Simple filters: Split into scalar (before join) and relation (inside TypeJoin)
        // - Complex filters (_and/_or with mixed scalar+relation): Apply whole filter after join
        // - Multi-level relation filters: Apply after all joins (like complex filters)

        let (chunk_scan, passage_scan) = match &vector_route {
            Some(route) => (
                self.chunk_route_scan(route, select, &collection, &scan_mapping)?,
                self.passage_route_scan(route, select, &collection, &scan_mapping)?,
            ),
            None => (None, None),
        };
        let routes_chunks = chunk_scan.is_some();
        let routes_passages = passage_scan.is_some();

        // A routed self scan under a read check fills its page with the rows
        // the check let through, not with the candidates it emitted: one page
        // of them is shared by the scan and the check above it.
        let routed = !routes_chunks && !routes_passages && vector_route.is_some();
        let accepted_rows = (routed && read_gated).then(vector_routing::AcceptedRows::new);

        // 1. Choose between IndexScanNode and ScanNode based on index availability
        let mut plan: Box<dyn PlanNode> = if let Some(scan) = chunk_scan.or(passage_scan) {
            scan
        } else if let Some(ref params) = index_scan {
            let mut index_scan_node =
                IndexScanNode::new((*collection).clone(), scan_mapping.clone(), params.clone())
                    .with_show_deleted(select.show_deleted);
            // Attach fetcher if available for on-demand index-based loading
            if let Some(ref fetcher) = self.fetcher {
                index_scan_node = index_scan_node.with_fetcher(fetcher.clone());
            }
            // Apply scalar filter as residual filter on IndexScanNode.
            // The index may only cover part of the filter (e.g., first field of composite index),
            // so remaining conditions are applied as post-filtering on the fetched documents.
            // Strip _alias for complex filters (same reason as ScanNode below).
            if let Some(ref filter) = scalar_filter {
                if is_complex_filter && filter.waits_for_scores() {
                    if let Some(f) = filter.split_for_scores().0 {
                        index_scan_node = index_scan_node
                            .with_explain_filter(f.clone())
                            .with_residual_filter(f);
                    }
                } else {
                    index_scan_node = index_scan_node
                        .with_explain_filter(filter.clone())
                        .with_residual_filter(filter.clone());
                }
            }
            Box::new(index_scan_node)
        } else {
            let mut scan = ScanNode::new((*collection).clone(), scan_mapping.clone())
                .with_show_deleted(select.show_deleted);
            // Attach fetcher if available for on-demand data loading
            if let Some(ref fetcher) = self.fetcher {
                scan = scan.with_fetcher(fetcher.clone());
            }
            if let Some(route) = vector_route {
                scan = scan.with_vector_route(route);
                if let Some(page) = &accepted_rows {
                    scan = scan.with_vector_page(page.clone());
                }
            } else if let Some(index) = self.chunk_source_index(select, &collection) {
                scan = scan.with_chunk_source_index(index);
            }
            // Keep separately supplied document IDs out of the scan filter.
            if let Some(ref doc_ids) = select.doc_ids {
                scan = scan.with_doc_ids(doc_ids.clone());
            } else if let Some(id) = point_id {
                // Preserve conjunctive `_docID: {_eq: ...}` point reads when a
                // complex filter (e.g. `_and` with a nested JSON or relation
                // conjunct) is deferred to a post-join SelectNode.
                scan = scan.with_point_doc_id(id.to_owned());
            }
            // Push scalar filter to ScanNode (matches Go DefraDB plan construction).
            // For complex filters, strip _alias conditions: they reference aliased
            // relation fields whose data is only available after TypeJoin populates
            // the relation index. The full filter (including _alias) is applied after
            // joins at the complex filter SelectNode.
            if let Some(ref filter) = scalar_filter {
                if is_complex_filter && filter.waits_for_scores() {
                    if let Some(f) = filter.split_for_scores().0 {
                        scan = scan.with_filter(f);
                    }
                } else {
                    scan = scan.with_filter(filter.clone());
                }
            }
            Box::new(scan)
        };

        // 1b. Detect encrypted-indexed fields in filter and wrap with SEFilterNode.
        // This enables the planner to recognize SE indexes and route equality filters
        // through tag-based matching instead of plaintext comparison on remote nodes.
        if let Some(ref filter) = select.filter {
            let se_conditions =
                se_detection::detect_se_filter_conditions(filter, &collection, &scan_mapping);
            if !se_conditions.is_empty() {
                debug!(
                    collection = %select.collection_name,
                    encrypted_fields = se_conditions.len(),
                    "Detected encrypted-indexed fields in filter, adding SEFilterNode"
                );
                plan = Box::new(SEFilterNode::new(plan, se_conditions));
            }
        }

        // 2. Apply join nodes BEFORE SelectNode (matches Go DefraDB plan construction order).
        // TypeJoin nodes wrap the raw ScanNode, and SelectNode wraps the join result.
        // For simple filters: relation filters are extracted and applied inside TypeJoin nodes
        // For complex filters: pass None, the full filter is applied after join
        let filter_for_joins = if is_complex_filter {
            None // Don't pass filter to TypeJoin for complex filters
        } else {
            filter_for_plan.as_ref()
        };
        let joins_result = self.apply_joins(
            plan,
            select,
            &collection,
            scan_mapping,
            0,
            select.exhaustive,
            filter_for_joins,
            &[select.field.output_name().to_string()],
        )?;
        plan = joins_result.0;
        scan_mapping = joins_result.1;
        let aggregate_internal_keys = joins_result.2;
        let join_provides_ordering = joins_result.3;

        // 3b. Apply joins for multi-level relation filter paths where the first relation
        // is NOT in the selection set. If the first relation IS selected, then apply_joins
        // already handles it via apply_multi_level_sub_joins.
        // Example: Book(filter: {author: {published: {rating: {_eq: 4.9}}}}) { name }
        // (no author selection, so we need to add the full join chain here)
        if let Some(ref filter) = filter_for_relation_paths {
            // Get relation names from selection
            let selected_relation_names: Vec<&str> = select
                .fields
                .iter()
                .filter_map(|f| {
                    if let Requestable::Select(s) = f {
                        Some(s.field.name.as_str())
                    } else {
                        None
                    }
                })
                .collect();

            let paths = self.relation_filter_paths(filter, &collection);
            let unselected_paths: Vec<_> = paths
                .iter()
                .map(Vec::as_slice)
                .filter(|path| {
                    path.first()
                        .is_some_and(|name| !selected_relation_names.contains(&name.as_str()))
                })
                .collect();
            (plan, scan_mapping) = self.apply_multi_level_filter_joins(
                plan,
                &unselected_paths,
                &collection,
                scan_mapping,
            )?;
        }

        // 3c. Apply joins for single-level relation fields referenced in filter but NOT in selection set.
        // This allows complex filters to evaluate conditions on relations even when those
        // relations aren't being returned in the output.
        // Example: Book(filter: {author: {verified: true}}) { name rating }
        // The `author` relation must be joined for the filter even though it's not selected.
        //
        // Skip relations that are part of multi-level paths (already handled above).
        // Also skip when filter_for_joins was provided (non-complex filter) because
        // apply_joins already handles relation filter joins via parent_filter.
        if filter_has_relations && filter_for_joins.is_none() {
            // Get the names of relation fields already joined from selection
            let selected_relation_names: Vec<&str> = select
                .fields
                .iter()
                .filter_map(|f| {
                    if let Requestable::Select(s) = f {
                        Some(s.field.name.as_str())
                    } else {
                        None
                    }
                })
                .collect();

            // Get relation names that are already handled as part of multi-level paths
            let multi_level_first_relations: Vec<String> = filter_for_relation_paths
                .as_ref()
                .map(|f| {
                    self.relation_filter_paths(f, &collection)
                        .into_iter()
                        .filter_map(|path| path.into_iter().next())
                        .collect()
                })
                .unwrap_or_default();

            // Create joins for filter relations not in selection and not in multi-level paths
            for relation_field_name in &filter_relation_fields {
                if selected_relation_names.contains(&relation_field_name.as_str()) {
                    continue; // Already joined from selection
                }
                if multi_level_first_relations.contains(relation_field_name) {
                    continue; // Already joined as part of multi-level path
                }

                // Find the relation field in the parent collection
                let relation_field = match collection.field_by_name(relation_field_name) {
                    Some(f) if f.kind.is_relation() => f,
                    _ => continue, // Not a valid relation field
                };

                let (new_plan, new_mapping) = self.apply_filter_relation_join(
                    plan,
                    &collection,
                    relation_field,
                    relation_field_name,
                    scan_mapping.clone(),
                )?;
                plan = new_plan;
                scan_mapping = new_mapping;
            }
        }

        // 3c. ORDER BY relation joins are now handled by apply_joins via synthetic selects,
        // which also enables join direction inversion for index-based ordering.

        // 3d. Apply SelectNode AFTER all joins (matches Go DefraDB plan order).
        // The SelectNode wraps the joined plan and applies scalar filters.
        // Note: Even with IndexScanNode, we may need a SelectNode for:
        //   - Field projection
        //   - Conditions not covered by the index
        if !is_complex_filter && (scalar_filter.is_some() || !select.fields.is_empty()) {
            let mut select_node = SelectNode::new(plan, scan_mapping.clone());
            if let Some(ref doc_ids) = select.doc_ids {
                select_node = select_node.with_doc_ids(doc_ids.clone());
            }
            // Store relation filter on SelectNode for explain display only.
            // The actual relation filtering is handled by TypeJoin's RelationFilter.
            // We must NOT apply it as a real filter because after TypeJoinMany merges
            // sub-filtered children, re-evaluating the parent's relation filter would
            // fail when sub-filter and parent filter target different values.
            if let Some(ref rel_filter) = relation_filter {
                select_node = select_node.with_explain_filter(rel_filter.clone());
            }
            plan = Box::new(select_node);
        } else if is_complex_filter && !select.fields.is_empty() {
            // For complex filters where there are no join-related fields,
            // still need SelectNode for field projection (filter applied below)
            if !needs_joins {
                let mut select_node = SelectNode::new(plan, scan_mapping.clone());
                if let Some(ref doc_ids) = select.doc_ids {
                    select_node = select_node.with_doc_ids(doc_ids.clone());
                }
                plan = Box::new(select_node);
            }
        }

        // 4. Apply complex filter after join (when merged document is available)
        // Complex filters contain _and/_or with mixed scalar and relation conditions
        // that must be evaluated together on the merged document.
        if is_complex_filter {
            if let Some(ref filter) = select.filter {
                let pre_agg_filter = if select.group_by.is_some() {
                    filter.split_alias().0
                } else {
                    filter.split_for_scores().0
                };
                if let Some(f) = pre_agg_filter {
                    let mut select_node =
                        SelectNode::new(plan, scan_mapping.clone()).with_filter(f);
                    if let Some(ref doc_ids) = select.doc_ids {
                        select_node = select_node.with_doc_ids(doc_ids.clone());
                    }
                    plan = Box::new(select_node);
                }
            }
        }

        // 4c. Check access before the BM25 nodes, so a row the reader cannot
        // read never reaches them: what a node reports of its search (the rows
        // it pulled, the documents it scored) is then only the reader's own.
        // The scores themselves were worked out before planning, over the
        // filter's candidates; the nodes only look them up for the rows that
        // arrive. Then add the BM25Nodes for the full-text search fields.
        let mut reads_gated = routes_passages;
        if !routes_passages {
            // The permission filter computes the function fields of every
            // document it admits, and only of those, so the conditions they
            // decide are applied directly above it.
            let computing = self.fetcher.clone().filter(|_| gated).map(|fetcher| {
                crate::plan::AuthorizedFunctionFieldsHandle::new(
                    crate::plan::AuthorizedFunctionFields::new(
                        fetcher,
                        gated_fields.clone(),
                        (*collection).clone(),
                        function_field_mapping,
                    ),
                )
            });
            (plan, reads_gated) =
                self.wrap_reporting_gate(plan, &collection, computing, accepted_rows);
            if let (true, Some(filter)) = (gated, deferred_function_filter) {
                plan = Box::new(SelectNode::new(plan, scan_mapping.clone()).with_filter(filter));
            }
        }
        plan = self.add_bm25_nodes(
            plan,
            select,
            &scan_mapping,
            &[select.field.output_name().to_string()],
            reads_gated,
        )?;

        // Apply the alias filter on the scores, before GroupBy/Aggregates/OrderBy/Limit.
        plan = self.add_similarity_nodes(plan, select, &scan_mapping, &collection)?;
        if !routes_chunks {
            plan = self.add_chunk_similarity_nodes(plan, select, &scan_mapping, &collection)?;
        }
        plan = Self::apply_similarity_alias_filter(plan, select, &scan_mapping);

        let ordered_prefix = if select.group_by.is_none()
            && select
                .fields
                .iter()
                .all(|field| !matches!(field, Requestable::Select(_) | Requestable::Aggregate(_)))
            && select
                .filter
                .as_ref()
                .is_none_or(|filter| !filter.has_relation_filters())
        {
            index_scan
                .as_ref()
                // Concatenating individually ordered branches guarantees no
                // common prefix. A later branch can still win the first page.
                .filter(|scan| !index_methods::is_merged(scan))
                .and_then(|scan| {
                    let index = collection
                        .indexes
                        .iter()
                        .find(|index| index.name == scan.index_name)?;
                    let order = select.order_by.as_ref()?;
                    let filter = select.filter.as_ref()?;
                    Some(
                        crate::planner::index_selection::filtered_index_order_prefix(
                            order, index, filter,
                        )
                        .0,
                    )
                })
                .unwrap_or(0)
        } else {
            0
        };

        // Apply GroupBy/OrderBy/Limit (or just OrderBy/Aggregates/Limit without GROUP BY)
        plan = self.apply_groupby_ordering_limit(
            plan,
            select,
            &scan_mapping,
            index_provides_ordering,
            join_provides_ordering,
            ordered_prefix,
            &aggregate_internal_keys,
        )?;

        Ok(PlanResult {
            plan,
            index_scan,
            ordering_only_fields,
            aggregate_internal_keys,
            warnings,
        })
    }

    /// Applies the deferred `_alias` filter on similarity results (non-grouped queries only).
    fn apply_similarity_alias_filter(
        mut plan: Box<dyn PlanNode>,
        select: &Select,
        scan_mapping: &crate::document::DocumentMapping,
    ) -> Box<dyn PlanNode> {
        // Aggregate alias conditions wait for the aggregate nodes.
        if select.group_by.is_none() {
            if let Some(ref filter) = select.filter {
                let (_row, alias_filter) = filter.split_for_scores();
                if let Some(alias_f) = alias_filter {
                    let aggregate_only_names: Vec<&str> = select
                        .fields
                        .iter()
                        .filter_map(|f| {
                            if let Requestable::Aggregate(agg) = f {
                                Some(agg.output_name())
                            } else {
                                None
                            }
                        })
                        .collect();
                    let (stripped_alias, _) =
                        alias_f.strip_aggregate_alias_conditions(&aggregate_only_names);
                    if !stripped_alias.conditions().is_empty() {
                        plan = Box::new(
                            SelectNode::new(plan, scan_mapping.clone()).with_filter(stripped_alias),
                        );
                    }
                }
            }
        }
        plan
    }

    /// Get a collection schema by name.
    pub fn collection(&self, name: &str) -> Option<&Arc<CollectionVersion>> {
        self.collections.get(name)
    }
}

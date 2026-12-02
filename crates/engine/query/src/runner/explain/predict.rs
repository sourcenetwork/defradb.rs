use identity::Did;
use rapidhash::{HashSetExt, RapidHashSet};
use schema::{CollectionVersion, FieldKind};
use serde_json::Value as JsonValue;

use crate::error::Result;
use crate::executor::GqlWarning;
use crate::fetcher::DocFetcher;
use crate::mapper::{Mutation, Requestable, Select};
use crate::planner::index_selection::{estimate_select, ESTIMATE_CAP};
use crate::planner::Planner;
use crate::query_parse::{parse_mutations_with_limits, parse_query_with_limits, ExplainType};
use crate::txn::TransactionRegistry;

use super::super::QueryRunner;

/// What one request is expected to read. Each scan's counts stop at
/// `ESTIMATE_CAP`; the request's counts are the sum over its scans, and
/// `bounded` says whether any scan stopped at the cap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Prediction {
    rows_scanned: u64,
    doc_fetches: u64,
    field_fetches: u64,
    index_fetches: u64,
    indexes: Vec<String>,
    bounded: bool,
}

impl Prediction {
    /// One scan of `count` rows (already capped) over documents of
    /// `fields_per_doc` stored fields, through `index` when one serves it.
    fn scan(count: u64, fields_per_doc: u64, index: Option<String>) -> Self {
        Self {
            rows_scanned: count,
            doc_fetches: count,
            field_fetches: count.saturating_mul(fields_per_doc),
            index_fetches: if index.is_some() { count } else { 0 },
            indexes: index.into_iter().collect(),
            bounded: count >= ESTIMATE_CAP,
        }
    }

    fn merge(&mut self, other: Self) {
        self.rows_scanned = self.rows_scanned.saturating_add(other.rows_scanned);
        self.doc_fetches = self.doc_fetches.saturating_add(other.doc_fetches);
        self.field_fetches = self.field_fetches.saturating_add(other.field_fetches);
        self.index_fetches = self.index_fetches.saturating_add(other.index_fetches);
        for index in other.indexes {
            if !self.indexes.contains(&index) {
                self.indexes.push(index);
            }
        }
        self.bounded |= other.bounded;
    }

    fn to_json(&self) -> JsonValue {
        serde_json::json!({
            "rowsScanned": self.rows_scanned,
            "docFetches": self.doc_fetches,
            "fieldFetches": self.field_fetches,
            "indexFetches": self.index_fetches,
            "indexes": self.indexes,
            "bounded": self.bounded,
        })
    }
}

impl<F: DocFetcher + 'static, R: TransactionRegistry> QueryRunner<F, R> {
    pub(crate) async fn predict_query_with_vars(
        &self,
        query: &str,
        variables: Option<&rapidhash::RapidHashMap<String, JsonValue>>,
        caller_identity: Option<Did>,
        _warnings: &mut Vec<GqlWarning>,
    ) -> Result<JsonValue> {
        let mut selects = parse_query_with_limits(query, variables, self.query_limits)?;
        if query.contains("@exhaustive") {
            for select in &mut selects {
                select.exhaustive = true;
            }
        }

        let collections = self.prediction_collections().await?;
        let mut operation_children = Vec::with_capacity(selects.len());
        let mut prediction = Prediction::default();
        for select in selects {
            let select_explain = self.explain_select(&select, ExplainType::Predict).await?;
            prediction.merge(
                self.predict_select(&select, &collections, caller_identity.clone())
                    .await?,
            );

            if Self::is_top_level_aggregate(&select) {
                operation_children.push(self.build_top_level_aggregate_explain(
                    &select,
                    select_explain,
                    ExplainType::Predict,
                ));
            } else {
                operation_children.push(serde_json::json!({
                    "selectTopNode": select_explain
                }));
            }
        }

        Ok(serde_json::json!({
            "explain": {
                "operationNode": operation_children,
                "prediction": prediction.to_json(),
            }
        }))
    }

    pub(crate) async fn predict_mutation_with_identity(
        &self,
        mutation_str: &str,
        caller_identity: Option<Did>,
    ) -> Result<JsonValue> {
        let mutations = parse_mutations_with_limits(mutation_str, None, self.query_limits)?;
        let collections = self.prediction_collections().await?;
        let mut operation_children = Vec::with_capacity(mutations.len());
        let mut prediction = Prediction::default();

        for mutation in mutations {
            let mutation_explain = self
                .explain_single_mutation(&mutation, ExplainType::Predict)
                .await?;
            prediction.merge(
                self.predict_mutation(&mutation, &collections, caller_identity.clone())
                    .await?,
            );
            operation_children.push(mutation_explain);
        }

        Ok(serde_json::json!({
            "explain": {
                "operationNode": operation_children,
                "prediction": prediction.to_json(),
            }
        }))
    }

    /// Every collection, for resolving relation targets and for the
    /// planner's index selection.
    async fn prediction_collections(&self) -> Result<Vec<CollectionVersion>> {
        let provider = self.effective_provider();
        let mut collections = Vec::new();
        for name in provider.list_collections().await? {
            if let Some(collection) = provider.get_collection(&name).await? {
                collections.push((*collection).clone());
            }
        }
        Ok(collections)
    }

    async fn predict_mutation(
        &self,
        mutation: &Mutation,
        collections: &[CollectionVersion],
        caller_identity: Option<Did>,
    ) -> Result<Prediction> {
        use crate::mapper::MutationType;

        if mutation.mutation_type == MutationType::Add {
            return Ok(Prediction::default());
        }

        let mut select = Select::new(&mutation.collection_name);
        select.filter = mutation.filter.clone();
        select.doc_ids = mutation.doc_ids.clone();
        self.predict_select(&select, collections, caller_identity)
            .await
    }

    async fn predict_select(
        &self,
        select: &Select,
        collections: &[CollectionVersion],
        caller_identity: Option<Did>,
    ) -> Result<Prediction> {
        if select.collection_name == "_commits" || select.is_encrypted {
            return Ok(Prediction {
                bounded: true,
                ..Prediction::default()
            });
        }

        let collection = self
            .effective_provider()
            .get_collection(&select.collection_name)
            .await?
            .ok_or_else(|| {
                crate::error::QueryError::collection_not_found(&select.collection_name)
            })?;
        crate::runner::plan::validate_root_select(select, &collection)?;

        let mut prediction = self
            .predict_scan(select, &collection, collections, caller_identity.clone())
            .await?;
        prediction.merge(
            Box::pin(self.predict_children(select, &collection, collections, caller_identity))
                .await?,
        );
        Ok(prediction)
    }

    /// The scans of a select's relation children. A relation child reads
    /// its target collection, predicted once like a select on that
    /// collection with the child's own filter and order.
    async fn predict_children(
        &self,
        select: &Select,
        collection: &CollectionVersion,
        collections: &[CollectionVersion],
        caller_identity: Option<Did>,
    ) -> Result<Prediction> {
        let mut prediction = Prediction::default();
        for field in &select.fields {
            let Requestable::Select(child) = field else {
                continue;
            };
            let Some(target) = relation_target(collection, &child.field.name, collections) else {
                continue;
            };
            let mut scan = (**child).clone();
            scan.collection_name = target.name.clone();
            scan.doc_ids = None;
            scan.cid = None;
            prediction.merge(
                self.predict_scan(&scan, target, collections, caller_identity.clone())
                    .await?,
            );
            prediction.merge(
                Box::pin(self.predict_children(
                    &scan,
                    target,
                    collections,
                    caller_identity.clone(),
                ))
                .await?,
            );
        }
        Ok(prediction)
    }

    /// The one scan a select reads from `collection`.
    async fn predict_scan(
        &self,
        select: &Select,
        collection: &CollectionVersion,
        collections: &[CollectionVersion],
        caller_identity: Option<Did>,
    ) -> Result<Prediction> {
        let fields_per_doc = stored_field_count(collection);
        // A count over documents the caller may not read would tell it how
        // many there are, so a gated collection reports the cap.
        if collection.policy.is_some() || self.app_read_check(caller_identity, collection).is_some()
        {
            return Ok(Prediction::scan(ESTIMATE_CAP, fields_per_doc, None));
        }
        // A CID of a branchable collection's own history, without a DocID,
        // returns every document visible at that state: that is a scan.
        let collection_cid =
            collection.is_branchable && select.doc_ids.as_deref().is_none_or(|ids| ids.is_empty());
        if let Some(ids) = select
            .cid
            .as_deref()
            .filter(|ids| !ids.is_empty() && !collection_cid)
        {
            return Ok(point_prediction(ids, fields_per_doc));
        }
        if let Some(ids) = select.doc_ids.as_deref().filter(|ids| !ids.is_empty()) {
            return Ok(point_prediction(ids, fields_per_doc));
        }
        if let Some(id) = crate::plan::ScanNode::point_id_for(None, select.filter.as_ref()) {
            return Ok(point_prediction(&[id.to_string()], fields_per_doc));
        }
        if let Some(prediction) = self
            .predict_index_scan(select, collection, collections, fields_per_doc)
            .await?
        {
            return Ok(prediction);
        }
        let count = self
            .fetcher
            .estimate_document_scan(&collection.name, select.show_deleted, ESTIMATE_CAP)
            .await?
            .unwrap_or(ESTIMATE_CAP);
        Ok(Prediction::scan(count, fields_per_doc, None))
    }

    /// The index scan the planner would pick for `select`, with the same
    /// selection: filter, compound upgrade for the order, `_or`, then order.
    async fn predict_index_scan(
        &self,
        select: &Select,
        collection: &CollectionVersion,
        collections: &[CollectionVersion],
        fields_per_doc: u64,
    ) -> Result<Option<Prediction>> {
        if !self.fetcher.supports_index_queries() {
            return Ok(None);
        }
        let estimates = estimate_select(self.fetcher.as_ref(), collection, select).await?;
        let planner = Planner::new(collections.to_vec()).with_index_estimates(estimates);
        let Some(mut params) = planner.select_index(select, collection) else {
            return Ok(None);
        };
        // The prediction leaves `limit` and `offset` out: it is the read a
        // request makes before a page stops it.
        params.limit = None;
        params.offset = 0;
        let count = self
            .fetcher
            .estimate_index_scan(&collection.name, &params, ESTIMATE_CAP)
            .await?
            .unwrap_or(ESTIMATE_CAP);
        Ok(Some(Prediction::scan(
            count,
            fields_per_doc,
            Some(params.index_name),
        )))
    }
}

/// The collection a relation field of `collection` points to.
fn relation_target<'a>(
    collection: &'a CollectionVersion,
    field_name: &str,
    collections: &'a [CollectionVersion],
) -> Option<&'a CollectionVersion> {
    let field = collection
        .fields
        .iter()
        .find(|field| field.name == field_name)?;
    match &field.kind {
        FieldKind::Named { .. } | FieldKind::Relation { .. } | FieldKind::SelfRef { .. } => {
            schema::related_collection(collection, &field.kind, collections)
        }
        _ => None,
    }
}

fn point_prediction(ids: &[String], fields_per_doc: u64) -> Prediction {
    let mut unique = RapidHashSet::new();
    for id in ids {
        unique.insert(id.as_str());
    }
    let mut prediction = Prediction::scan(unique.len() as u64, fields_per_doc, None);
    prediction.bounded = false;
    prediction
}

fn stored_field_count(collection: &CollectionVersion) -> u64 {
    collection
        .fields
        .iter()
        .filter(|field| !field.id.is_empty() && field.name != "_docID")
        .count() as u64
}

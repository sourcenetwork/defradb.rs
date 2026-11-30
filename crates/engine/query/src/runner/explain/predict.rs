use identity::Did;
use rapidhash::{HashSetExt, RapidHashSet};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use crate::error::Result;
use crate::executor::GqlWarning;
use crate::fetcher::DocFetcher;
use crate::mapper::{Mutation, Requestable, Select};
use crate::planner::index_selection::{
    can_be_ordered_by_index, estimate_select, filter_to_index_scan, or_filter_to_index_scan,
    select_best_index_with_estimates, IndexEstimates, IndexScanParams, IndexScanType, ESTIMATE_CAP,
};
use crate::query_parse::{parse_mutations_with_limits, parse_query_with_limits, ExplainType};
use crate::txn::TransactionRegistry;

use super::super::QueryRunner;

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

        let mut operation_children = Vec::with_capacity(selects.len());
        let mut prediction = Prediction::default();
        for select in selects {
            let select_explain = self.explain_select(&select, ExplainType::Predict).await?;
            prediction.merge(
                self.predict_select(&select, caller_identity.clone())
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
        let mut operation_children = Vec::with_capacity(mutations.len());
        let mut prediction = Prediction::default();

        for mutation in mutations {
            let mutation_explain = self
                .explain_single_mutation(&mutation, ExplainType::Predict)
                .await?;
            prediction.merge(
                self.predict_mutation(&mutation, caller_identity.clone())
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

    async fn predict_mutation(
        &self,
        mutation: &Mutation,
        caller_identity: Option<Did>,
    ) -> Result<Prediction> {
        use crate::mapper::MutationType;

        if mutation.mutation_type == MutationType::Add {
            return Ok(Prediction::default());
        }

        let mut select = Select::new(&mutation.collection_name);
        select.filter = mutation.filter.clone();
        select.doc_ids = mutation.doc_ids.clone();
        self.predict_select(&select, caller_identity).await
    }

    async fn predict_select(
        &self,
        select: &Select,
        caller_identity: Option<Did>,
    ) -> Result<Prediction> {
        let _ = caller_identity;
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

        let fields_per_doc = stored_field_count(&collection);
        let mut prediction = if let Some(doc_ids) = select
            .doc_ids
            .as_deref()
            .filter(|doc_ids| !doc_ids.is_empty())
        {
            point_prediction(doc_ids, fields_per_doc)
        } else if let Some(index_prediction) = self.predict_index_scan(select, &collection).await? {
            index_prediction
        } else {
            self.predict_collection_scan(select, fields_per_doc).await?
        };

        for field in &select.fields {
            if let Requestable::Select(child) = field {
                prediction
                    .merge(Box::pin(self.predict_select(child, caller_identity.clone())).await?);
            }
        }

        Ok(prediction)
    }

    async fn predict_index_scan(
        &self,
        select: &Select,
        collection: &CollectionVersion,
    ) -> Result<Option<Prediction>> {
        if select.show_deleted
            || collection.indexes.is_empty()
            || !self.fetcher.supports_index_queries()
        {
            return Ok(None);
        }

        let estimates = estimate_select(self.fetcher.as_ref(), collection, select).await?;
        let empty_estimates = IndexEstimates::default();
        let estimates = estimates
            .as_ref()
            .map(|estimates| &estimates.estimates)
            .unwrap_or(&empty_estimates);

        let params = if let Some(filter) = select.filter.as_ref() {
            let best = select_best_index_with_estimates(filter, &collection.indexes, estimates)
                .and_then(|index| {
                    filter_to_index_scan(
                        filter,
                        index,
                        select.order_by.as_ref(),
                        &collection.fields,
                        None,
                        0,
                    )
                });
            best.or_else(|| {
                or_filter_to_index_scan(filter, &collection.indexes, &collection.fields)
            })
        } else {
            select.order_by.as_ref().and_then(|order| {
                collection.indexes.iter().find_map(|index| {
                    let (can_order, needs_reverse) = can_be_ordered_by_index(order, index);
                    can_order.then(|| IndexScanParams {
                        index_name: index.name.clone(),
                        scan_type: IndexScanType::PrefixScan {
                            prefix_values: vec![],
                            reverse: needs_reverse,
                        },
                        limit: None,
                        offset: 0,
                        value_filter: None,
                        cursor_seek: None,
                    })
                })
            })
        };

        let Some(params) = params else {
            return Ok(None);
        };
        let count = self
            .fetcher
            .estimate_index_scan(&collection.name, &params, ESTIMATE_CAP)
            .await?
            .unwrap_or(ESTIMATE_CAP);
        let fields_per_doc = stored_field_count(collection);
        Ok(Some(Prediction {
            rows_scanned: count,
            doc_fetches: count,
            field_fetches: count.saturating_mul(fields_per_doc),
            index_fetches: count,
            indexes: vec![params.index_name],
            bounded: count >= ESTIMATE_CAP,
        }))
    }

    async fn predict_collection_scan(
        &self,
        select: &Select,
        fields_per_doc: u64,
    ) -> Result<Prediction> {
        let count = self
            .fetcher
            .estimate_document_scan(&select.collection_name, select.show_deleted, ESTIMATE_CAP)
            .await?
            .unwrap_or(ESTIMATE_CAP);
        Ok(Prediction {
            rows_scanned: count,
            doc_fetches: count,
            field_fetches: count.saturating_mul(fields_per_doc),
            index_fetches: 0,
            indexes: Vec::new(),
            bounded: count >= ESTIMATE_CAP,
        })
    }
}

fn point_prediction(doc_ids: &[String], fields_per_doc: u64) -> Prediction {
    let mut unique = RapidHashSet::new();
    for doc_id in doc_ids {
        unique.insert(doc_id.as_str());
    }
    let count = unique.len() as u64;
    Prediction {
        rows_scanned: count,
        doc_fetches: count,
        field_fetches: count.saturating_mul(fields_per_doc),
        index_fetches: 0,
        indexes: Vec::new(),
        bounded: false,
    }
}

fn stored_field_count(collection: &CollectionVersion) -> u64 {
    collection
        .fields
        .iter()
        .filter(|field| !field.id.is_empty() && field.name != "_docID")
        .count() as u64
}

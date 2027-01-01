//! The relation work a query does on its rows after its plan: relation
//! aggregates, cleaning fields only a filter read, and nested `limit` and
//! `offset`. A view's source query needs the same work done inside the
//! view's plan, before its rows are renamed or fed to a lens.

use std::sync::Arc;

use rapidhash::{RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use crate::error::Result;
use crate::mapper::{Requestable, Select};

use super::super::QueryRunner;
use super::relation_aggregate::{blob_relation_targets, float32_relation_targets, Float32Sum};

/// What a select needs to finish its rows, computed once per query.
pub(crate) struct RelationRowFinish {
    select: Select,
    aggregate_internal_keys: RapidHashMap<String, (String, String)>,
    float32_targets: RapidHashMap<String, Float32Sum>,
    blob_targets: RapidHashMap<String, RapidHashSet<String>>,
}

impl RelationRowFinish {
    /// Finishes rows of `select` over `collection`, read through a plan whose
    /// aggregate joins render under `aggregate_internal_keys`.
    pub(crate) fn new(
        select: Select,
        aggregate_internal_keys: RapidHashMap<String, (String, String)>,
        collection: &CollectionVersion,
        collections: &RapidHashMap<String, Arc<CollectionVersion>>,
    ) -> Self {
        let float32_targets = float32_relation_targets(&select, collection, collections);
        let blob_targets = blob_relation_targets(&select, collection, collections);
        Self {
            select,
            aggregate_internal_keys,
            float32_targets,
            blob_targets,
        }
    }

    /// Whether rows of the select need any finishing at all.
    pub(crate) fn needed(select: &Select) -> bool {
        select
            .fields
            .iter()
            .any(|field| matches!(field, Requestable::Aggregate(_) | Requestable::Select(_)))
    }

    /// The rows, finished as the query runner finishes a query's rows.
    pub(crate) fn finish(&self, rows: Vec<JsonValue>) -> Result<Vec<JsonValue>> {
        let rows = QueryRunner::compute_relation_aggregates(
            rows,
            &self.select,
            &self.aggregate_internal_keys,
            &self.float32_targets,
            &self.blob_targets,
        )?;
        let rows = QueryRunner::clean_filter_only_relation_fields(rows, &self.select);
        Ok(limit_relations(rows, &self.select))
    }
}

/// Applies the `limit` and `offset` of every relation list `select` nests, at
/// every depth (`defra.view.query_arguments`). A list's own window is taken
/// before the lists inside its rows are cut.
fn limit_relations(rows: Vec<JsonValue>, select: &Select) -> Vec<JsonValue> {
    let mut rows = QueryRunner::apply_relation_limits(rows, select);
    for field in &select.fields {
        let Requestable::Select(nested) = field else {
            continue;
        };
        if !nested
            .fields
            .iter()
            .any(|field| matches!(field, Requestable::Select(_)))
        {
            continue;
        }
        for row in &mut rows {
            match row.get_mut(nested.field.output_name()) {
                Some(JsonValue::Array(items)) => {
                    *items = limit_relations(std::mem::take(items), nested);
                }
                Some(related @ JsonValue::Object(_)) => {
                    let limited = limit_relations(vec![related.take()], nested).pop();
                    *related = limited.unwrap_or_default();
                }
                _ => {}
            }
        }
    }
    rows
}

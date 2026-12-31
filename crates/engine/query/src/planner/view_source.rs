//! The source select a view's query runs as, read from the select its
//! definition stores (`defra.view.stored_query`), with docID as the last sort
//! key of every list it orders (`defra.view.order.docid_ties`,
//! `defra.view.order.nested`, `ViewOutputOrder`).
//!
//! Ties are broken here, when the query runs, and never stored, so a view's
//! definition holds the query as Go stores it.

use rapidhash::{RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use serde_json::Value;

use crate::document::DocumentMapping;
use crate::error::{QueryError, Result};
use crate::mapper::{OrderBy, OrderCondition, OrderDirection, Requestable, Select};
use crate::plan::row_key::RowsBy;
use crate::plan::ViewRowsNode;
use crate::planner::{PlanNode, Planner};
use crate::runner::RelationRowFinish;
use crate::select_decode::select_from_go_json;
use crate::view_shape::{QueryScope, QueryShape};

/// How the views a request reads order their documents, each by name.
#[derive(Debug, Default)]
pub(crate) struct ViewOrders {
    /// The views looked at.
    pub(crate) seen: RapidHashSet<String>,
    /// The views whose every output comes from one document of their query,
    /// or one group of it. Any other is one group.
    pub(crate) per_document: RapidHashSet<String>,
    /// Those of them that read their top-level documents in no particular
    /// order.
    pub(crate) unordered: RapidHashSet<String>,
}

/// The key every view list is finally ordered by.
const DOC_ID: &str = "_docID";

impl Planner {
    /// The select the stored `query` of the view named `view` runs as. Its top
    /// level keeps its aliases, those of its relations and its `GROUP`
    /// included, since the view's own fields carry those names. A nested
    /// selection returns its fields under their own names, which the view's
    /// mapping renames, except an aggregate, or a relation it selects more
    /// than once, each returned under its output name.
    ///
    /// An unordered view ([`Planner::with_view_orders`]) gets no docID key at
    /// its top level. One that reads another view gets none either: with no
    /// keys left to compare, its rows sort by row key.
    pub(crate) fn view_source_select(&self, view: &str, query: &Value) -> Result<Select> {
        let mut select = select_from_go_json(query)?;
        let root = self.get_collection(&select.collection_name);
        let stored_order = select.order_by.clone();
        self.order_view_level(&mut select, root.as_deref(), true);
        if self.view_orders.unordered.contains(view) {
            select.order_by = stored_order;
        } else if root.is_some_and(|root| root.query.is_some()) {
            select.order_by = Some(stored_order.unwrap_or_default());
        }
        Ok(select)
    }

    /// What puts the outputs of the live view `view` into groups. `source`
    /// is the select it runs as, and `mapping` that of its rows.
    pub(crate) fn rows_by(
        &self,
        view: &CollectionVersion,
        source: &Select,
        mapping: &DocumentMapping,
    ) -> Result<RowsBy> {
        if !self.view_orders.per_document.contains(&view.name) {
            return Ok(RowsBy::Whole);
        }
        if let Some(group_by) = &source.group_by {
            let indexes = group_by
                .fields
                .iter()
                .map(|field| {
                    mapping.first_index_of_name(field).ok_or_else(|| {
                        QueryError::internal(format!("a view's groupBy field {field} has no value"))
                    })
                })
                .collect::<Result<_>>()?;
            return Ok(RowsBy::Values(indexes));
        }
        let scope = view
            .query
            .as_ref()
            .map(|query| QueryShape::of(&query.query))
            .transpose()?
            .map(|shape| shape.scope());
        Ok(match scope {
            Some(QueryScope::Single) => RowsBy::SourceDocument,
            _ => RowsBy::RootDocument,
        })
    }

    /// `plan`, the plan of a view's source `select`, with its rows finished
    /// as a query's are: relation aggregates computed, nested `limit` and
    /// `offset` applied. `aggregate_internal_keys` are the plan's.
    pub(crate) fn finish_view_rows(
        &self,
        plan: Box<dyn PlanNode>,
        select: Select,
        aggregate_internal_keys: RapidHashMap<String, (String, String)>,
    ) -> Box<dyn PlanNode> {
        if !RelationRowFinish::needed(&select) {
            return plan;
        }
        let Some(collection) = self.get_collection(&select.collection_name) else {
            return plan;
        };
        let mapping = plan.document_map().clone();
        let finish = RelationRowFinish::new(
            select,
            aggregate_internal_keys,
            &collection,
            &self.collections,
        );
        Box::new(ViewRowsNode::new(plan, mapping, finish))
    }

    /// Orders `select`, a selection of `collection`'s documents, by docID
    /// last, then each relation list and aggregate target under it.
    fn order_view_level(
        &self,
        select: &mut Select,
        collection: Option<&CollectionVersion>,
        top: bool,
    ) {
        if select.group_by.is_none() {
            break_ties(&mut select.order_by);
        }
        let repeated = repeated_selections(select);
        for field in &mut select.fields {
            match field {
                Requestable::Field(field) if !top => field.alias = None,
                Requestable::Select(nested) => {
                    if !top && !repeated.contains(&nested.field.name) {
                        nested.field.alias = None;
                    }
                    match self.related(collection, &nested.field.name) {
                        Some(target) => {
                            self.order_view_level(nested, Some(&target), false);
                            // A similarity search bounds its rows by parent.
                            nested.read_once = nested.group_by.is_none()
                                && !nested
                                    .fields
                                    .iter()
                                    .any(|field| matches!(field, Requestable::Similarity(_)));
                        }
                        None => self.order_unrelated(nested),
                    }
                }
                Requestable::Aggregate(aggregate) => {
                    for target in &mut aggregate.targets {
                        if self.related(collection, &target.host_name).is_some() {
                            break_ties(&mut target.order);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// A nested selection that is no relation, such as `_version` or a
    /// `groupBy`'s `GROUP`: its own documents keep their order, and relations
    /// under it are ordered as any are.
    fn order_unrelated(&self, select: &mut Select) {
        let repeated = repeated_selections(select);
        for field in &mut select.fields {
            match field {
                Requestable::Field(field) => field.alias = None,
                Requestable::Select(nested) => {
                    if !repeated.contains(&nested.field.name) {
                        nested.field.alias = None;
                    }
                    self.order_unrelated(nested);
                }
                _ => {}
            }
        }
    }

    /// The collection `field` of `collection` relates to, if it is a relation,
    /// found as the join that reads it finds it.
    fn related(
        &self,
        collection: Option<&CollectionVersion>,
        field: &str,
    ) -> Option<std::sync::Arc<CollectionVersion>> {
        let collection = collection?;
        let relation = collection.field_by_name(field)?;
        self.resolve_relation_target_collection(collection, relation, field)
            .ok()
    }
}

/// The names `select` holds more than one nested selection of, told apart only
/// by their aliases.
fn repeated_selections(select: &Select) -> RapidHashSet<String> {
    let mut seen = RapidHashSet::default();
    select
        .fields
        .iter()
        .filter_map(|field| match field {
            Requestable::Select(nested) => Some(&nested.field.name),
            _ => None,
        })
        .filter(|name| !seen.insert(*name))
        .cloned()
        .collect()
}

/// Appends ascending docID to `order`, or orders by it alone when there is no
/// order, unless docID already decides it.
fn break_ties(order: &mut Option<OrderBy>) {
    let order = order.get_or_insert_with(OrderBy::new);
    let decided = order
        .conditions
        .iter()
        .any(|condition| condition.fields.len() == 1 && condition.fields[0] == DOC_ID);
    if !decided {
        order
            .conditions
            .push(OrderCondition::new(DOC_ID, OrderDirection::Asc));
    }
}

#[cfg(test)]
#[path = "view_source_tests.rs"]
mod tests;

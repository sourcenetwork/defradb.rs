mod aggregate;
mod average;
mod bind;
mod decimal;
mod expression;
mod join;
mod memory;
mod pattern;
mod plan;
mod value;

use identity::auth::Caller;
use pgwire::api::results::{FieldInfo, Response};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use query::{QueryRequest, TransactionGuard};
use schema::{FieldDescription, FieldKind};
use serde_json::Value;
use sqlparser::ast::{Query, Select, SetExpr, TableFactor};

use super::query_join::WorkSlice;
use super::{pg_error, DefraQueryHandler};
use crate::bridge::join::{alias_name, has_joins};
use memory::Budget;
use plan::{check_clauses, Plan};

/// Rows asked for at once. The byte budget also bounds each page.
const PAGE_ROWS: usize = 1000;

pub(super) struct Input {
    /// Which relation of the FROM clause holds the field.
    pub slot: usize,
    pub source: String,
    pub field: String,
    pub datatype: Type,
}

struct Source {
    table: String,
    /// A view's rows have no document IDs to page by.
    view: bool,
    filter: Option<String>,
    ordered: Vec<String>,
    inputs: Vec<Input>,
}

/// Whether a row holds this field's own value, not another document.
fn has_values(field: &FieldDescription) -> bool {
    field.kind.is_scalar() || matches!(field.kind, FieldKind::ScalarArray(_))
}

fn selected(query: &Query) -> PgWireResult<&Select> {
    match crate::bridge::unwrap_query(query).body.as_ref() {
        SetExpr::Select(select) => Ok(select),
        _ => Err(bind::unsupported("HAVING requires SELECT")),
    }
}

impl DefraQueryHandler {
    async fn having_source(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Source> {
        let select = selected(query)?;
        if select.from.len() != 1 {
            return Err(bind::unsupported("HAVING requires exactly one FROM source"));
        }
        let TableFactor::Table {
            name,
            alias,
            args: None,
            sample: None,
            ..
        } = &select.from[0].relation
        else {
            return Err(bind::unsupported("HAVING requires a simple table source"));
        };
        if alias
            .as_ref()
            .is_some_and(|alias| !alias.columns.is_empty())
        {
            return Err(bind::unsupported("alias column list in HAVING queries"));
        }
        let table = crate::bridge::object_name_to_string(name);
        let source = alias
            .as_ref()
            .map(|alias| alias_name(&alias.name).into_owned())
            .unwrap_or_else(|| table.clone());
        let collection = self
            .statement_collections(txn_id, caller)?
            .get_collection(&table)
            .await
            .map_err(|error| PgWireError::ApiError(Box::new(error)))?
            .ok_or_else(|| pg_error("42P01", format!("relation \"{table}\" does not exist")))?;
        let inputs = collection
            .fields
            .iter()
            .filter(|field| has_values(field))
            .map(|field| Input {
                slot: 0,
                source: source.clone(),
                field: field.name.clone(),
                datatype: crate::types::field_kind_to_pg_type(&field.kind),
            })
            .collect();
        let types: crate::bridge::FieldTypeMap = collection
            .fields
            .iter()
            .filter_map(|field| {
                if let FieldKind::Scalar(kind) = &field.kind {
                    Some((field.name.clone(), *kind))
                } else {
                    None
                }
            })
            .collect();
        let filter = select.selection.as_ref().and_then(|expr| {
            use crate::bridge::expr::{bind_filter, Filter};
            use schema::ScalarKind;
            let bound = bind_filter(expr, Some(&types)).ok()?;
            // Only push comparisons whose literal and column have the same
            // representation. The plan still applies the SQL predicate.
            let Filter::Compare(field, "_eq", value) = &bound else {
                return None;
            };
            match (types.get(*field)?, value.as_ref()) {
                (ScalarKind::NillableString | ScalarKind::String, Filter::Text(_)) => {
                    Some(bound.render())
                }
                (
                    ScalarKind::NillableInt | ScalarKind::Int,
                    Filter::Numeric { quoted: false, .. },
                ) if bound.compares_exactly(&|_| true) => Some(bound.render()),
                _ => None,
            }
        });
        // A cursor ordered by a complete scalar index can seek to the
        // previous page boundary, including within a run of equal keys.
        let ordered = collection
            .indexes
            .iter()
            .filter_map(|index| {
                let [field] = index.fields.as_slice() else {
                    return None;
                };
                if !index.is_ordered() || field.descending {
                    return None;
                }
                use schema::ScalarKind::{Int, NillableInt, NillableString, String};
                match types.get(&field.name)? {
                    String | NillableString | Int | NillableInt => Some(field.name.clone()),
                    _ => None,
                }
            })
            .collect();
        Ok(Source {
            ordered,
            filter,
            table,
            view: collection.query.is_some(),
            inputs,
        })
    }

    pub(super) async fn describe_having(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        check_clauses(query)?;
        if selected(query)?.from.is_empty() {
            return Plan::describe(query, &[], None);
        }
        if has_joins(selected(query)?) {
            return self.describe_join_having(query, txn_id, caller).await;
        }
        let source = self.having_source(query, txn_id, caller).await?;
        Plan::describe(query, &source.inputs, None)
    }

    pub(super) async fn handle_having(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        check_clauses(query)?;
        if selected(query)?.from.is_empty() {
            let mut plan = Plan::bind(query, &[], None)?;
            let mut budget = Budget(self.join_memory_bytes);
            if !plan.returns_no_rows() {
                plan.push(&[], &mut budget)?;
            }
            return plan.finish(budget).await;
        }
        // Every page reads one snapshot: the session's transaction, or a
        // read-only one that ends with this statement.
        let guard;
        let snapshot;
        let txn_id = match txn_id {
            Some(id) => id,
            None => {
                guard = TransactionGuard::begin_as(
                    self.executor.as_ref(),
                    super::session_context(caller),
                    true,
                )
                .await
                .map_err(|error| pg_error("XX000", error.to_string()))?;
                snapshot = guard.handle().map(ToString::to_string).unwrap_or_default();
                &snapshot
            }
        };
        if has_joins(selected(query)?) {
            return self.handle_join_having(query, txn_id, caller).await;
        }
        let source = self.having_source(query, Some(txn_id), caller).await?;
        let mut plan = Plan::bind(query, &source.inputs, None)?;
        let mut budget = Budget(self.join_memory_bytes);
        if !plan.returns_no_rows() {
            self.push_rows(&source, &mut plan, &mut budget, txn_id, caller)
                .await?;
        }
        plan.finish(budget).await
    }

    async fn push_rows(
        &self,
        source: &Source,
        plan: &mut Plan,
        budget: &mut Budget,
        txn_id: &str,
        caller: Option<&Caller>,
    ) -> PgWireResult<()> {
        let table = &source.table;
        let slots = plan.input_slots();
        let fields = source
            .inputs
            .iter()
            .enumerate()
            .filter(|(index, _)| slots.contains(index))
            .map(|(_, input)| input.field.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let fields = if fields.is_empty() { "_docID" } else { &fields };
        let filter = source
            .filter
            .as_ref()
            .map(|predicate| format!(", filter: {{{predicate}}}"))
            .unwrap_or_default();
        let order = plan
            .grouping_columns()
            .map(|slot| &source.inputs[slot].field)
            .find(|name| source.ordered.contains(name))
            .map(|name| format!(", order: [{{{name}: ASC}}]"))
            .unwrap_or_default();
        let mut after = String::new();
        let mut slice = WorkSlice::default();
        loop {
            let graphql = if source.view {
                format!("query {{ {table} {{ {fields} }} }}")
            } else {
                format!(
                    "query {{ _cursor {{ {table}(first: {PAGE_ROWS}{filter}{order}{after}) {{ {fields} }} \
                     _pageInfo {{ hasNext endCursor }} }} }}"
                )
            };
            let mut request = Self::session_request(QueryRequest::new(graphql), caller);
            request.context = request.context.with_result_memory_bytes(budget.0);
            let response =
                Self::execute_request_on(self.executor.as_ref(), request, Some(txn_id)).await?;
            if response.has_errors() {
                if response
                    .errors
                    .iter()
                    .any(|error| error.code() == Some(query::limits::RESULT_MEMORY_EXCEEDED))
                {
                    return Err(Budget::exceeded());
                }
                return Err(pg_error("XX000", super::format_errors(&response.errors)));
            }
            let data = response.data.unwrap_or_default();
            let before = budget.0;
            budget.value(&data)?;
            let reserved = before - budget.0;
            let page = if source.view { &data } else { &data["_cursor"] };
            for doc in page[table.as_str()].as_array().into_iter().flatten() {
                slice.step().await;
                let row = source
                    .inputs
                    .iter()
                    .map(|input| doc.get(&input.field).cloned().unwrap_or(Value::Null))
                    .collect::<Vec<_>>();
                plan.push(&row, budget)?;
            }
            budget.0 += reserved;
            let info = &page["_pageInfo"];
            match info["endCursor"].as_str() {
                Some(end) if info["hasNext"] == true => after = format!(", after: \"{end}\""),
                _ => return Ok(()),
            }
        }
    }
}

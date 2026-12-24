mod aggregate;
mod average;
mod bind;
mod decimal;
mod expression;
mod memory;
mod plan;
mod value;

use identity::auth::Caller;
use pgwire::api::results::{FieldInfo, Response};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use query::{QueryRequest, TransactionGuard};
use serde_json::Value;
use sqlparser::ast::{Query, SetExpr, TableFactor};

use super::{pg_error, DefraQueryHandler};
use crate::bridge::join::alias_name;
use memory::Budget;
use plan::Plan;

/// Rows asked for at once. The byte budget also bounds each page.
const PAGE_ROWS: usize = 1000;

pub(super) struct Input {
    pub source: String,
    pub field: String,
    pub datatype: Type,
}

struct Source {
    table: String,
    /// A view's rows have no document IDs to page by.
    view: bool,
    inputs: Vec<Input>,
}

impl DefraQueryHandler {
    async fn having_source(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Source> {
        let SetExpr::Select(select) = query.body.as_ref() else {
            return Err(bind::unsupported("HAVING requires SELECT"));
        };
        if select.from.len() != 1 {
            return Err(bind::unsupported("HAVING requires exactly one FROM source"));
        }
        let TableFactor::Table { name, alias, .. } = &select.from[0].relation else {
            return Err(bind::unsupported("HAVING requires a table source"));
        };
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
            .filter(|field| field.kind.is_scalar())
            .map(|field| Input {
                source: source.clone(),
                field: field.name.clone(),
                datatype: crate::types::field_kind_to_pg_type(&field.kind),
            })
            .collect();
        Ok(Source {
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
        let source = self.having_source(query, txn_id, caller).await?;
        Plan::describe(query, &source.inputs)
    }

    pub(super) async fn handle_having(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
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
        let source = self.having_source(query, Some(txn_id), caller).await?;
        let mut plan = Plan::bind(query, &source.inputs)?;
        let mut budget = Budget(self.join_memory_bytes);
        self.push_rows(&source, &mut plan, &mut budget, txn_id, caller)
            .await?;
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
        let mut after = String::new();
        loop {
            let graphql = if source.view {
                format!("query {{ {table} {{ {fields} }} }}")
            } else {
                format!(
                    "query {{ _cursor {{ {table}(first: {PAGE_ROWS}{after}) {{ {fields} }} \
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
            let page = if source.view { &data } else { &data["_cursor"] };
            for doc in page[table.as_str()].as_array().into_iter().flatten() {
                let row = source
                    .inputs
                    .iter()
                    .map(|input| doc.get(&input.field).cloned().unwrap_or(Value::Null))
                    .collect::<Vec<_>>();
                plan.push(&row, budget)?;
            }
            let info = &page["_pageInfo"];
            match info["endCursor"].as_str() {
                Some(end) if info["hasNext"] == true => after = format!(", after: \"{end}\""),
                _ => return Ok(()),
            }
        }
    }
}

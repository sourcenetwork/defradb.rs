mod aggregate;
mod average;
mod bind;
mod expression;
pub(super) mod plan;
mod value;

use crate::identifier::FoldedIdent as _;
use identity::auth::Caller;
use pgwire::api::results::{FieldInfo, Response};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use schema::FieldKind;
use serde_json::Value;
use sqlparser::ast::{Query, SetExpr, TableFactor};

use super::{pg_error, DefraQueryHandler};
use plan::Plan;

pub(super) struct Input {
    pub source: String,
    pub field: String,
    pub datatype: Type,
}

impl DefraQueryHandler {
    async fn having_inputs(&self, query: &Query) -> PgWireResult<(String, Vec<Input>)> {
        let query = crate::bridge::unwrap_query(query);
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
            .map(|alias| alias.name.folded())
            .unwrap_or_else(|| table.clone());
        let collection = self
            .collections
            .get_collection(&table)
            .await
            .map_err(|error| PgWireError::ApiError(Box::new(error)))?
            .ok_or_else(|| pg_error("42P01", format!("relation \"{table}\" does not exist")))?;
        let inputs = collection
            .fields
            .iter()
            .filter(|field| {
                field.kind.is_scalar() || matches!(&field.kind, FieldKind::ScalarArray(_))
            })
            .map(|field| Input {
                source: source.clone(),
                field: field.name.clone(),
                datatype: crate::types::field_kind_to_pg_type(&field.kind),
            })
            .collect();
        Ok((table, inputs))
    }

    pub(super) async fn describe_having(&self, query: &Query) -> PgWireResult<Vec<FieldInfo>> {
        let query = crate::bridge::unwrap_query(query);
        if let SetExpr::Select(select) = query.body.as_ref() {
            if crate::bridge::join::has_joins(select) {
                return self.describe_join_having(query).await;
            }
        }
        let (_, inputs) = self.having_inputs(query).await?;
        Plan::describe(query, &inputs)
    }

    pub(super) async fn handle_having(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let query = crate::bridge::unwrap_query(query);
        if let SetExpr::Select(select) = query.body.as_ref() {
            if crate::bridge::join::has_joins(select) {
                return self.handle_join_having(query, txn_id, caller).await;
            }
        }
        let (table, inputs) = self.having_inputs(query).await?;
        let mut plan = Plan::bind(query, &inputs)?;
        if plan.returns_no_rows() {
            return plan.finish();
        }
        let slots = plan.input_slots();
        let fields = inputs
            .iter()
            .enumerate()
            .filter(|(index, _)| slots.contains(index))
            .map(|(_, input)| input.field.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let fields = if fields.is_empty() { "_docID" } else { &fields };
        let graphql = format!("query {{ {table} {{ {fields} }} }}");
        let response = self.execute_graphql(&graphql, txn_id, caller).await?;
        if response.has_errors() {
            return Err(pg_error("XX000", super::format_errors(&response.errors)));
        }
        if let Some(rows) = response
            .data
            .as_ref()
            .and_then(|data| data.get(&table))
            .and_then(Value::as_array)
        {
            for doc in rows {
                let row = inputs
                    .iter()
                    .map(|input| doc.get(&input.field).cloned().unwrap_or(Value::Null))
                    .collect::<Vec<_>>();
                plan.push(&row)?;
            }
        }
        plan.finish()
    }
}

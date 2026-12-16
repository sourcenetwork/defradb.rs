use identity::auth::Caller;
use pgwire::api::results::{FieldInfo, Response};
use pgwire::error::PgWireResult;
use serde_json::Value;
use sqlparser::ast::{GroupByExpr, Query, SelectItem, SetExpr};

use super::bind::JoinPlan;
use super::{DefraQueryHandler, JoinColumn, JoinSource, JoinWalker};
use crate::bridge::join::{join_selection, JoinSelection};
use crate::handler::having::{plan::Plan, Input};

fn selection(query: &Query) -> PgWireResult<JoinSelection> {
    let SetExpr::Select(select) = query.body.as_ref() else {
        unreachable!("HAVING query is SELECT")
    };
    let mut raw = select.as_ref().clone();
    raw.group_by = GroupByExpr::Expressions(Vec::new(), Vec::new());
    raw.having = None;
    raw.projection = vec![SelectItem::Wildcard(Default::default())];
    join_selection(&raw).map_err(|error| super::pg_error("42601", error.to_string()))
}

fn inputs(sources: &[JoinSource<'_>], columns: &[JoinColumn<'_>]) -> Vec<Input> {
    columns
        .iter()
        .map(|column| Input {
            source: sources[column.source].alias.into(),
            field: column.field.into(),
            datatype: column.pg_type.clone(),
        })
        .collect()
}

impl DefraQueryHandler {
    pub(in crate::handler) async fn describe_join_having(
        &self,
        query: &Query,
    ) -> PgWireResult<Vec<FieldInfo>> {
        let selection = selection(query)?;
        let sources = self.join_sources(&selection).await?;
        let bound = JoinPlan::bind(&sources, &selection)?;
        Plan::describe(query, &inputs(&sources, &bound.columns))
    }

    pub(in crate::handler) async fn handle_join_having(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let selection = selection(query)?;
        let sources = self.join_sources(&selection).await?;
        let bound = JoinPlan::bind(&sources, &selection)?;
        let inputs = inputs(&sources, &bound.columns);
        let mut plan = Plan::bind(query, &inputs)?;
        let slots = plan.input_slots();
        let requested = bound
            .columns
            .iter()
            .enumerate()
            .filter(|(index, _)| slots.contains(index))
            .map(|(_, column)| column.clone())
            .collect::<Vec<_>>();
        let mut documents = Vec::with_capacity(sources.len());
        for (index, source) in sources.iter().enumerate() {
            let fields = super::build_field_list(index, &requested, &bound.joins);
            let table = &source.collection.name;
            let graphql = format!("query {{ {table} {{ {fields} }} }}");
            documents.push(self.join_documents(table, &graphql, txn_id, caller).await?);
        }
        let mut walker = JoinWalker::from_joins(&sources, &bound.joins, &documents);
        while walker.advance() {
            let row = bound
                .columns
                .iter()
                .map(|column| walker.value(column).cloned().unwrap_or(Value::Null))
                .collect::<Vec<_>>();
            plan.push(&row)?;
        }
        plan.finish()
    }
}

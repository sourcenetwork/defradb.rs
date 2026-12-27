//! HAVING over a join: the join reads and pairs the rows, the plan groups them.

use std::ops::ControlFlow;
use std::sync::Arc;

use identity::auth::Caller;
use pgwire::api::results::{FieldInfo, Response};
use pgwire::error::PgWireResult;
use schema::CollectionVersion;
use serde_json::Value;
use sqlparser::ast::{visit_expressions, BinaryOperator, Expr, GroupByExpr, Query, SetExpr};

use super::memory::Budget;
use super::plan::Plan;
use super::{has_values, selected, DefraQueryHandler, Input};
use crate::bridge::join::{
    translate_join, validate_with, JoinColumn, JoinItem, JoinPlan, JoinTable,
};
use crate::handler::query_join::{applies_to_input, JoinSink};
use crate::handler::translation_error;

struct Joined {
    /// The query, its WHERE cut down to what the inputs' reads do not apply.
    query: Query,
    join: JoinPlan,
    schemas: Vec<Arc<CollectionVersion>>,
    inputs: Vec<Input>,
}

struct Rows<'rows> {
    plan: &'rows mut Plan,
    inputs: &'rows [Input],
    slots: &'rows [usize],
    row: Vec<Value>,
}

impl JoinSink for Rows<'_> {
    fn row(&mut self, documents: &[&Value], budget: &mut usize) -> PgWireResult<()> {
        for &index in self.slots {
            let input = &self.inputs[index];
            self.row[index] = documents[input.slot]
                .get(&input.field)
                .cloned()
                .unwrap_or(Value::Null);
        }
        let mut left = Budget(*budget);
        let pushed = self.plan.push(&self.row, &mut left);
        *budget = left.0;
        pushed
    }
}

/// A read filter compares a pattern or a cast by its own rules, and a row it
/// drops cannot come back. The plan evaluates these after the join.
fn needs_sql(expression: &Expr) -> bool {
    visit_expressions(expression, |part| match part {
        Expr::Like { .. } | Expr::ILike { .. } | Expr::Cast { .. } => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    })
    .is_break()
}

fn conjuncts(expression: Expr, output: &mut Vec<Expr>) {
    match expression {
        Expr::Nested(inner) => conjuncts(*inner, output),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            conjuncts(*left, output);
            conjuncts(*right, output);
        }
        expression => output.push(expression),
    }
}

fn conjunction(terms: Vec<Expr>) -> Option<Expr> {
    // An OR among the terms keeps its parentheses.
    terms
        .into_iter()
        .map(|term| Expr::Nested(Box::new(term)))
        .reduce(|left, right| Expr::BinaryOp {
            left: Box::new(left),
            op: BinaryOperator::And,
            right: Box::new(right),
        })
}

/// WHERE as the part the inputs' reads apply and the part left for the plan.
fn split_where(
    selection: Option<Expr>,
    join: &JoinPlan,
    schemas: &[Arc<CollectionVersion>],
) -> (Option<Expr>, Option<Expr>) {
    let mut terms = Vec::new();
    if let Some(selection) = selection {
        conjuncts(selection, &mut terms);
    }
    let (reads, rest) = terms
        .into_iter()
        .partition(|term| !needs_sql(term) && applies_to_input(join, term, schemas));
    (conjunction(reads), conjunction(rest))
}

fn innermost(mut query: &mut Query) -> &mut Query {
    while matches!(query.body.as_ref(), SetExpr::Query(_)) {
        let SetExpr::Query(inner) = query.body.as_mut() else {
            unreachable!("just matched")
        };
        query = inner;
    }
    query
}

impl DefraQueryHandler {
    async fn joined(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Joined> {
        let select = selected(query)?;
        let mut layer = query;
        while let SetExpr::Query(inner) = layer.body.as_ref() {
            validate_with(layer, select).map_err(translation_error)?;
            layer = inner;
        }
        // The join only pairs rows. Grouping, paging and the projection are
        // the plan's, and so is refusing the page clauses it does not apply.
        // None of them reach the join translation.
        let mut paired = select.clone();
        paired.projection = Vec::new();
        paired.group_by = GroupByExpr::Expressions(Vec::new(), Vec::new());
        paired.having = None;
        paired.distinct = None;
        paired.selection = None;
        let mut unpaged = layer.clone();
        unpaged.order_by = None;
        unpaged.limit = None;
        unpaged.offset = None;
        unpaged.fetch = None;
        unpaged.limit_by = Vec::new();
        unpaged.locks = Vec::new();
        unpaged.for_clause = None;
        unpaged.settings = None;
        unpaged.format_clause = None;
        let mut join = translate_join(&paired, &unpaged).map_err(translation_error)?;
        let schemas = self.join_schemas(&join, txn_id, caller).await?;
        let inputs = schemas
            .iter()
            .enumerate()
            .flat_map(|(slot, schema)| {
                let source = &join.qualifiers[slot];
                schema
                    .fields
                    .iter()
                    .filter(|field| has_values(field))
                    .map(move |field| Input {
                        slot,
                        source: source.clone(),
                        field: field.name.clone(),
                        datatype: crate::types::field_kind_to_pg_type(&field.kind),
                    })
            })
            .collect();
        let mut query = query.clone();
        if let SetExpr::Select(select) = innermost(&mut query).body.as_mut() {
            let (reads, rest) = split_where(select.selection.take(), &join, &schemas);
            select.selection = rest;
            join.predicate = reads.map(Box::new);
        }
        Ok(Joined {
            query,
            join,
            schemas,
            inputs,
        })
    }

    pub(super) async fn describe_join_having(
        &self,
        query: &Query,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        let Joined {
            query,
            join,
            schemas,
            inputs,
        } = self.joined(query, txn_id, caller).await?;
        let fields = Plan::describe(&query, &inputs, Some(&join))?;
        Self::check_join(join, &schemas)?;
        Ok(fields)
    }

    pub(super) async fn handle_join_having(
        &self,
        query: &Query,
        txn_id: &str,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let Joined {
            query,
            mut join,
            schemas,
            inputs,
        } = self.joined(query, Some(txn_id), caller).await?;
        let mut plan = Plan::bind(&query, &inputs, Some(&join))?;
        if plan.returns_no_rows() {
            Self::check_join(join, &schemas)?;
            return plan.finish(Budget(self.join_memory_bytes)).await;
        }
        let slots: Vec<_> = plan.input_slots().into_iter().collect();
        // Only the fields the plan reads are fetched, beside the join keys.
        join.projection = slots
            .iter()
            .map(|&index| JoinItem::Column {
                source: JoinColumn {
                    table: Some(JoinTable::Qualifier(inputs[index].slot)),
                    field: inputs[index].field.clone(),
                },
                alias: String::new(),
            })
            .collect();
        let mut rows = Rows {
            plan: &mut plan,
            inputs: &inputs,
            slots: &slots,
            row: vec![Value::Null; inputs.len()],
        };
        let left = self
            .walk_join(join, &schemas, Some(txn_id), caller, &mut rows)
            .await?;
        plan.finish(Budget(left)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{parse_statement, unwrap_query};

    #[test]
    #[mantra_macros::req_test("defra.postgres.group.join.having")]
    fn only_exact_conditions_reach_the_reads() {
        let schemas: Vec<_> = [
            "type People { id: Int name: String score: Float }",
            "type Orders { owner: Int amount: Int }",
        ]
        .map(|sdl| Arc::new(query::parse_sdl(sdl).unwrap().remove(0)))
        .into();
        for (condition, reads, rest) in [
            (
                "p.id > 1 AND o.amount > 5",
                "(p.id > 1) AND (o.amount > 5)",
                "",
            ),
            (
                "(p.id > 1 AND p.name LIKE 'A_ice')",
                "(p.id > 1)",
                "(p.name LIKE 'A_ice')",
            ),
            (
                "p.id = CAST('1' AS BIGINT)",
                "",
                "(p.id = CAST('1' AS BIGINT))",
            ),
            (
                "p.id = 9007199254740993.0",
                "",
                "(p.id = 9007199254740993.0)",
            ),
            ("p.id IN (1, 2.5)", "", "(p.id IN (1, 2.5))"),
            ("p.id BETWEEN -1e3 AND 5", "", "(p.id BETWEEN -1e3 AND 5)"),
            (
                "p.id > 9223372036854775807 AND p.id > 9223372036854775808",
                "(p.id > 9223372036854775807)",
                "(p.id > 9223372036854775808)",
            ),
            (
                "p.id >= -9223372036854775808",
                "(p.id >= -9223372036854775808)",
                "",
            ),
            (
                "p.score > 1.5 AND p.score < 1e999",
                "(p.score > 1.5)",
                "(p.score < 1e999)",
            ),
            (
                "p.name = '2026-01-01T00:00:00Z'",
                "",
                "(p.name = '2026-01-01T00:00:00Z')",
            ),
            ("o.amount IS NULL", "", "(o.amount IS NULL)"),
            ("p.id = 1 OR o.amount > 5", "", "(p.id = 1 OR o.amount > 5)"),
        ] {
            let sql = format!(
                "SELECT p.id FROM People p LEFT JOIN Orders o ON p.id = o.owner WHERE {condition}"
            );
            let Ok(Some(sqlparser::ast::Statement::Query(query))) = parse_statement(&sql) else {
                panic!("a query: {sql}")
            };
            let SetExpr::Select(select) = unwrap_query(&query).body.as_ref() else {
                panic!("a SELECT: {sql}")
            };
            let mut paired = select.clone();
            let selection = paired.selection.take();
            let join = translate_join(&paired, &query).unwrap();
            let text = |part: Option<Expr>| part.map_or(String::new(), |expr| expr.to_string());
            let (pushed, kept) = split_where(selection, &join, &schemas);
            assert_eq!(
                (text(pushed).as_str(), text(kept).as_str()),
                (reads, rest),
                "{sql}"
            );
        }
    }
}

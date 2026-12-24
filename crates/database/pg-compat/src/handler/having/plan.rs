use std::sync::Arc;

use futures::stream;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo, QueryResponse, Response};
use pgwire::error::{PgWireError, PgWireResult};
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use serde_json::Value;
use sqlparser::ast::{Expr, GroupByExpr, OrderByKind, Query, SelectItem, SetExpr};

use super::aggregate::{Accumulator, Aggregate};
use super::bind::{peel, unsupported, Binder};
use super::expression::Expression;
use super::memory::Budget;
use super::value::{compare, key, truth};
use super::Input;
use crate::bridge::join::{alias_name, unsupported_page, JoinPlan};
use crate::handler::query_join::WorkSlice;

/// Groups keep the order their first rows arrived in.
struct Group {
    position: usize,
    states: Vec<Accumulator>,
}

struct Output {
    row: Vec<Value>,
    order: Vec<Value>,
}

pub(super) struct Plan {
    pub fields: Vec<FieldInfo>,
    keys: Vec<Expression>,
    aggregates: Vec<Aggregate>,
    projection: Vec<Expression>,
    filter: Option<Expression>,
    having: Expression,
    order: Vec<(Expression, bool, bool)>,
    skip: usize,
    take: usize,
    distinct: bool,
    groups: RapidHashMap<Vec<Value>, Group>,
}

fn repeated(clause: &str) -> PgWireError {
    super::super::pg_error("42601", format!("multiple {clause} clauses not allowed"))
}

impl Plan {
    pub fn input_slots(&self) -> RapidHashSet<usize> {
        let mut slots = RapidHashSet::default();
        for key in &self.keys {
            key.columns(&mut slots);
        }
        if let Some(filter) = &self.filter {
            filter.columns(&mut slots);
        }
        for aggregate in &self.aggregates {
            if let Some(argument) = &aggregate.argument {
                argument.columns(&mut slots);
            }
            if let Some(filter) = &aggregate.filter {
                filter.columns(&mut slots);
            }
        }
        slots
    }

    /// LIMIT 0 answers with the columns alone, before any row is read.
    pub fn returns_no_rows(&self) -> bool {
        self.take == 0
    }

    pub fn bind(query: &Query, inputs: &[Input], join: Option<&JoinPlan>) -> PgWireResult<Self> {
        Self::bind_mode(query, inputs, join, false)
    }

    pub fn describe(
        query: &Query,
        inputs: &[Input],
        join: Option<&JoinPlan>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        Ok(Self::bind_mode(query, inputs, join, true)?.fields)
    }

    fn bind_mode(
        query: &Query,
        inputs: &[Input],
        join: Option<&JoinPlan>,
        describe: bool,
    ) -> PgWireResult<Self> {
        // Parentheses around the whole SELECT add clauses to its one page.
        let mut layers = vec![query];
        let mut query = query;
        while let SetExpr::Query(inner) = query.body.as_ref() {
            query = inner;
            layers.push(query);
        }
        for layer in &layers {
            if let Some(clause) = unsupported_page(layer) {
                return Err(unsupported(format!(
                    "{clause} is not supported in HAVING queries"
                )));
            }
        }
        let SetExpr::Select(select) = query.body.as_ref() else {
            return Err(unsupported("HAVING requires SELECT"));
        };
        let mut binder = Binder::new(inputs, join, describe);
        let mut output = Vec::new();
        for item in &select.projection {
            output.push(match item {
                SelectItem::ExprWithAlias { expr, alias } => {
                    (expr.clone(), alias_name(alias).into_owned())
                }
                SelectItem::UnnamedExpr(expr) => (
                    expr.clone(),
                    match peel(expr) {
                        Expr::Identifier(ident) => ident.value.clone(),
                        Expr::CompoundIdentifier(parts) => parts.last().unwrap().value.clone(),
                        Expr::Function(function) => function.name.to_string().to_lowercase(),
                        _ => "?column?".into(),
                    },
                ),
                _ => {
                    return Err(unsupported(
                        "HAVING queries require explicit SELECT expressions",
                    ))
                }
            });
        }
        let group_ast = match &select.group_by {
            GroupByExpr::Expressions(expressions, modifiers) if modifiers.is_empty() => expressions,
            _ => return Err(unsupported("unsupported GROUP BY modifiers")),
        };
        for expression in group_ast {
            let expression = match peel(expression) {
                Expr::Value(value) if matches!(value.value, sqlparser::ast::Value::Number(..)) => {
                    let index = expression
                        .to_string()
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| index.checked_sub(1));
                    index
                        .and_then(|index| output.get(index))
                        .map(|(expression, _)| expression.clone())
                        .ok_or_else(|| unsupported("GROUP BY position is not in SELECT"))?
                }
                Expr::Identifier(name) if !inputs.iter().any(|input| input.field == name.value) => {
                    let mut matching = output
                        .iter()
                        .filter(|(_, alias)| *alias == alias_name(name));
                    let first = matching
                        .next()
                        .ok_or_else(|| unsupported(format!("unknown GROUP BY alias: {name}")))?;
                    if matching.next().is_some() {
                        return Err(unsupported(format!("ambiguous GROUP BY alias: {name}")));
                    }
                    first.0.clone()
                }
                _ => expression.clone(),
            };
            let key = binder.expression(&expression, false)?;
            binder.group_ast.push(expression);
            binder.keys.push(key);
        }
        let filter = select
            .selection
            .as_ref()
            .map(|expr| binder.expression(expr, false))
            .transpose()?;
        let projection = output
            .iter()
            .map(|(expr, _)| binder.expression(expr, true))
            .collect::<PgWireResult<Vec<_>>>()?;
        let having = binder.expression(select.having.as_ref().expect("HAVING route"), true)?;
        if having.datatype() != pgwire::api::Type::BOOL
            && !matches!(having, Expression::Literal(Value::Null))
        {
            return Err(super::super::pg_error(
                "42804",
                "argument of HAVING must be type boolean".into(),
            ));
        }
        let mut order = Vec::new();
        for order_by in layers
            .iter()
            .rev()
            .filter_map(|layer| layer.order_by.as_ref())
        {
            if !order.is_empty() {
                return Err(repeated("ORDER BY"));
            }
            let OrderByKind::Expressions(expressions) = &order_by.kind else {
                return Err(unsupported(
                    "ORDER BY ALL is not supported in HAVING queries",
                ));
            };
            for expression in expressions {
                let resolved = match peel(&expression.expr) {
                    Expr::Identifier(name) => output
                        .iter()
                        .find(|(_, alias)| *alias == alias_name(name))
                        .map(|(expr, _)| expr),
                    Expr::Value(value)
                        if matches!(value.value, sqlparser::ast::Value::Number(..)) =>
                    {
                        expression
                            .expr
                            .to_string()
                            .parse::<usize>()
                            .ok()
                            .and_then(|index| index.checked_sub(1))
                            .and_then(|index| output.get(index))
                            .map(|(expr, _)| expr)
                    }
                    _ => None,
                }
                .unwrap_or(&expression.expr);
                let ascending = expression.options.asc.unwrap_or(true);
                order.push((
                    binder.expression(resolved, true)?,
                    ascending,
                    expression.options.nulls_first.unwrap_or(!ascending),
                ));
            }
        }
        let fields = output
            .iter()
            .zip(&projection)
            .map(|((_, label), expr)| {
                FieldInfo::new(
                    label.clone(),
                    None,
                    None,
                    expr.datatype(),
                    FieldFormat::Text,
                )
            })
            .collect();
        let literal = |expression: &Expr| {
            expression
                .to_string()
                .parse::<usize>()
                .map_err(|_| unsupported("LIMIT and OFFSET require nonnegative integers"))
        };
        let mut offset = None;
        let mut limit = None;
        for layer in &layers {
            if let Some(value) = &layer.offset {
                if offset.replace(&value.value).is_some() {
                    return Err(repeated("OFFSET"));
                }
            }
            if let Some(value) = &layer.limit {
                if limit.replace(value).is_some() {
                    return Err(repeated("LIMIT"));
                }
            }
        }
        let skip = offset
            .filter(|_| !describe)
            .map(literal)
            .transpose()?
            .unwrap_or(0);
        let take = limit
            .filter(|_| !describe)
            .map(literal)
            .transpose()?
            .unwrap_or(usize::MAX);
        let mut plan = Self {
            fields,
            keys: binder.keys,
            aggregates: binder.aggregates,
            projection,
            filter,
            having,
            order,
            skip,
            take,
            distinct: select.distinct.is_some(),
            groups: RapidHashMap::new(),
        };
        if plan.keys.is_empty() {
            // One implicit group exists even for an empty input.
            let group = plan.new_group();
            plan.groups.insert(Vec::new(), group);
        }
        Ok(plan)
    }

    fn new_group(&self) -> Group {
        Group {
            position: self.groups.len(),
            states: (0..self.aggregates.len())
                .map(|_| Accumulator::default())
                .collect(),
        }
    }

    pub fn push(&mut self, row: &[Value], budget: &mut Budget) -> PgWireResult<()> {
        if let Some(filter) = &self.filter {
            if truth(&filter.evaluate(row, &[], &[])?, "WHERE")? != Some(true) {
                return Ok(());
            }
        }
        let keys = self
            .keys
            .iter()
            .map(|expression| expression.evaluate(row, &[], &[]).map(key))
            .collect::<PgWireResult<Vec<_>>>()?;
        if !self.groups.contains_key(&keys) {
            budget.entry::<(Vec<Value>, Group)>(&keys)?;
            budget.debit(self.aggregates.len() * size_of::<Accumulator>())?;
            let group = self.new_group();
            self.groups.insert(keys.clone(), group);
        }
        let group = self.groups.get_mut(&keys).expect("the group was just kept");
        for (aggregate, state) in self.aggregates.iter().zip(&mut group.states) {
            aggregate.accumulate(state, row, budget)?;
        }
        Ok(())
    }

    pub async fn finish(mut self, mut budget: Budget) -> PgWireResult<Response> {
        if self.returns_no_rows() {
            return Ok(Response::Query(QueryResponse::new(
                Arc::new(self.fields),
                stream::empty(),
            )));
        }
        let mut slice = WorkSlice::default();
        let mut rows = Vec::new();
        let mut seen = RapidHashSet::default();
        budget.debit(self.groups.len() * size_of::<(Vec<Value>, Group)>())?;
        let mut groups: Vec<_> = std::mem::take(&mut self.groups).into_iter().collect();
        groups.sort_unstable_by_key(|(_, group)| group.position);
        for (keys, group) in &groups {
            slice.step().await;
            let values = self
                .aggregates
                .iter()
                .zip(&group.states)
                .map(|(aggregate, state)| aggregate.value(state))
                .collect::<PgWireResult<Vec<_>>>()?;
            if truth(&self.having.evaluate(&[], keys, &values)?, "HAVING")? != Some(true) {
                continue;
            }
            let row = self
                .projection
                .iter()
                .map(|expression| expression.evaluate(&[], keys, &values))
                .collect::<PgWireResult<Vec<_>>>()?;
            if self.distinct {
                if seen.contains(&row) {
                    continue;
                }
                budget.entry::<Vec<Value>>(&row)?;
                seen.insert(row.clone());
            }
            let order = self
                .order
                .iter()
                .map(|(expression, _, _)| expression.evaluate(&[], keys, &values))
                .collect::<PgWireResult<Vec<_>>>()?;
            budget.debit(2 * size_of::<Output>())?;
            for value in row.iter().chain(&order) {
                budget.value(value)?;
            }
            rows.push(Output { row, order });
        }
        drop(groups);
        let mut failure = None;
        rows.sort_by(|a, b| {
            for (index, (_, ascending, nulls_first)) in self.order.iter().enumerate() {
                let (a, b) = (&a.order[index], &b.order[index]);
                let ordering = match (a.is_null(), b.is_null()) {
                    (true, true) => std::cmp::Ordering::Equal,
                    (true, false) => {
                        if *nulls_first {
                            std::cmp::Ordering::Less
                        } else {
                            std::cmp::Ordering::Greater
                        }
                    }
                    (false, true) => {
                        if *nulls_first {
                            std::cmp::Ordering::Greater
                        } else {
                            std::cmp::Ordering::Less
                        }
                    }
                    _ => match compare(a, b) {
                        Ok(Some(ordering)) => {
                            if *ascending {
                                ordering
                            } else {
                                ordering.reverse()
                            }
                        }
                        Ok(None) => std::cmp::Ordering::Equal,
                        Err(error) => {
                            failure = Some(error);
                            std::cmp::Ordering::Equal
                        }
                    },
                };
                if !ordering.is_eq() {
                    return ordering;
                }
            }
            std::cmp::Ordering::Equal
        });
        if let Some(error) = failure {
            return Err(error);
        }
        let schema = Arc::new(self.fields);
        let mut encoded = Vec::new();
        for output in rows.into_iter().skip(self.skip).take(self.take) {
            slice.step().await;
            let mut encoder = DataRowEncoder::new(schema.clone());
            for (value, field) in output.row.iter().zip(schema.iter()) {
                crate::encode::encode_value(&mut encoder, Some(value), field.datatype())?;
            }
            let row = encoder.take_row();
            budget.debit(2 * size_of_val(&row) + row.data.len())?;
            encoded.push(Ok(row));
        }
        Ok(Response::Query(QueryResponse::new(
            schema,
            stream::iter(encoded),
        )))
    }
}

use std::sync::Arc;

use futures::stream;
use pgwire::api::results::{FieldFormat, FieldInfo, QueryResponse, Response};
use pgwire::error::{PgWireError, PgWireResult};
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use serde_json::Value;
use sqlparser::ast::{Distinct, Expr, GroupByExpr, OrderByKind, Query, SelectItem, SetExpr};

use super::aggregate::{Accumulator, Aggregate};
use super::bind::{peel, unsupported, Binder};
use super::expression::Expression;
use super::memory::Budget;
use super::value::{compare, truth, Identity};
use super::Input;
use crate::bridge::catalog::bind::window_value;
use crate::bridge::join::{alias_name, unsupported_page, validate_with, JoinPlan};
use crate::handler::query_join::{JoinRowEncoder, WorkSlice};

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
    groups: RapidHashMap<Identity, Group>,
}

/// The query and those inside its parentheses, outermost first. Parentheses
/// around the whole SELECT add clauses to its one page.
fn layers(query: &Query) -> Vec<&Query> {
    let mut layers = vec![query];
    let mut query = query;
    while let SetExpr::Query(inner) = query.body.as_ref() {
        query = inner;
        layers.push(query);
    }
    layers
}

/// Refuses every clause the plan does not apply, before anything is read.
pub(super) fn check_clauses(query: &Query) -> PgWireResult<()> {
    let select = super::selected(query)?;
    let of_select = if select.into.is_some() {
        Some("SELECT INTO")
    } else if select.qualify.is_some() {
        Some("QUALIFY")
    } else if select.top.is_some() {
        Some("TOP")
    } else if matches!(select.distinct, Some(Distinct::On(_))) {
        Some("DISTINCT ON")
    } else {
        None
    };
    let clause = of_select.or_else(|| {
        layers(query).into_iter().find_map(|layer| {
            // An unused read-only CTE changes nothing.
            unsupported_page(layer).or(validate_with(layer, select).err().map(|_| "WITH"))
        })
    });
    match clause {
        Some(clause) => Err(unsupported(format!(
            "{clause} is not supported in HAVING queries"
        ))),
        None => Ok(()),
    }
}

/// The SELECT expression a GROUP BY or ORDER BY position or label names.
fn referenced<'output>(
    clause: &str,
    expression: &Expr,
    output: &'output [(Expr, String)],
) -> PgWireResult<Option<&'output Expr>> {
    match peel(expression) {
        Expr::Value(value) => {
            let sqlparser::ast::Value::Number(text, _) = &value.value else {
                return Ok(None);
            };
            if text.bytes().any(|byte| !byte.is_ascii_digit()) {
                return Err(super::super::pg_error(
                    "42601",
                    format!("non-integer constant in {clause}"),
                ));
            }
            text.parse::<usize>()
                .ok()
                .and_then(|index| output.get(index.checked_sub(1)?))
                .map(|(expression, _)| Some(expression))
                .ok_or_else(|| {
                    super::super::pg_error(
                        "42P10",
                        format!("{clause} position {text} is not in select list"),
                    )
                })
        }
        Expr::Identifier(name) => {
            let mut matching = output
                .iter()
                .filter(|(_, alias)| *alias == alias_name(name))
                .map(|(expression, _)| expression);
            let first = matching.next();
            if matching.any(|other| Some(other) != first) {
                return Err(super::super::pg_error(
                    "42702",
                    format!("{clause} \"{}\" is ambiguous", alias_name(name)),
                ));
            }
            Ok(first)
        }
        _ => Ok(None),
    }
}

fn repeated(clause: &str) -> PgWireError {
    super::super::pg_error("42601", format!("multiple {clause} clauses not allowed"))
}

impl Plan {
    pub fn grouping_columns(&self) -> impl Iterator<Item = usize> + '_ {
        self.keys.iter().filter_map(|key| match key {
            Expression::Column(slot, _) => Some(*slot),
            _ => None,
        })
    }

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
        let layers = layers(query);
        let select = super::selected(query)?;
        let mut binder = Binder::new(inputs, join, describe);
        if select.projection.len() > i16::MAX as usize {
            return Err(super::super::pg_error(
                "54011",
                "too many columns in HAVING result".into(),
            ));
        }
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
            // GROUP BY prefers an input column to a label.
            let expression = match peel(expression) {
                Expr::Identifier(name) if inputs.iter().any(|input| input.field == name.value) => {
                    expression
                }
                _ => referenced("GROUP BY", expression, &output)?.unwrap_or(expression),
            }
            .clone();
            let key = binder.expression(&expression, false)?;
            binder.group_ast.push(expression);
            binder.keys.push(key);
        }
        let filter = select
            .selection
            .as_ref()
            .map(|expr| binder.predicate(expr, false, "WHERE"))
            .transpose()?;
        let projection = output
            .iter()
            .map(|(expr, _)| binder.expression(expr, true))
            .collect::<PgWireResult<Vec<_>>>()?;
        let having = binder.predicate(
            select.having.as_ref().expect("HAVING route"),
            true,
            "HAVING",
        )?;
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
                let resolved =
                    referenced("ORDER BY", &expression.expr, &output)?.unwrap_or(&expression.expr);
                let ascending = expression.options.asc.unwrap_or(true);
                let bound = binder.expression(resolved, true)?;
                if select.distinct.is_some() && !projection.contains(&bound) {
                    return Err(super::super::pg_error(
                        "42P10",
                        "for SELECT DISTINCT, ORDER BY expressions must appear in select list"
                            .into(),
                    ));
                }
                order.push((
                    bound,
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
        let bound = |expression: &Expr| {
            window_value(expression, describe)
                .ok_or_else(|| unsupported("LIMIT and OFFSET require nonnegative integers"))
        };
        let mut offset = None;
        let mut inner_limit = false;
        let mut limit = None;
        for layer in &layers {
            if let Some(value) = &layer.offset {
                if offset.replace(&value.value).is_some() {
                    return Err(repeated("OFFSET"));
                }
            }
            if let Some(value) = &layer.limit {
                inner_limit = offset.is_some() && layer.offset.is_none();
                if limit.replace(value).is_some() {
                    return Err(repeated("LIMIT"));
                }
            }
        }
        let skip = offset.map(bound).transpose()?.flatten().unwrap_or(0);
        let take = limit
            .map(bound)
            .transpose()?
            .flatten()
            .unwrap_or(usize::MAX);
        let take = if inner_limit {
            take.saturating_sub(skip)
        } else {
            take
        };
        Ok(Self {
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
        })
    }

    fn retain_group(&mut self, keys: Identity, budget: &mut Budget) -> PgWireResult<()> {
        budget.entry::<(Identity, Group)>(&keys.0)?;
        budget.debit(self.aggregates.len() * size_of::<Accumulator>())?;
        let group = self.new_group();
        self.groups.insert(keys, group);
        Ok(())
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
            .map(|expression| expression.evaluate(row, &[], &[]))
            .collect::<PgWireResult<Vec<_>>>()
            .map(Identity)?;
        if !self.groups.contains_key(&keys) {
            self.retain_group(keys.clone(), budget)?;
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
        if self.keys.is_empty() && self.groups.is_empty() {
            self.retain_group(Identity(Vec::new()), &mut budget)?;
        }
        let mut slice = WorkSlice::default();
        let mut rows = Vec::new();
        let mut seen = RapidHashSet::default();
        budget.debit(self.groups.len() * size_of::<(Identity, Group)>())?;
        let mut groups: Vec<_> = std::mem::take(&mut self.groups).into_iter().collect();
        groups.sort_unstable_by_key(|(_, group)| group.position);
        for (Identity(keys), group) in &groups {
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
                let identity = Identity(row.clone());
                if seen.contains(&identity) {
                    continue;
                }
                budget.entry::<Identity>(&row)?;
                seen.insert(identity);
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
        // The encoder pays for each field before it writes it.
        let mut encoder = JoinRowEncoder::reporting(budget.0, Budget::exceeded);
        for output in rows.into_iter().skip(self.skip).take(self.take) {
            slice.step().await;
            encoder.reserve_row()?;
            for (value, field) in output.row.iter().zip(schema.iter()) {
                encoder.value(Some(value), field)?;
            }
            encoded.push(Ok(encoder.take_row(schema.len())));
        }
        Ok(Response::Query(QueryResponse::new(
            schema,
            stream::iter(encoded),
        )))
    }
}

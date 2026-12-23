use std::sync::Arc;

use crate::identifier::FoldedIdent as _;
use futures::stream;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo, QueryResponse, Response};
use pgwire::error::PgWireResult;
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use serde_json::Value;
use sqlparser::ast::{Expr, GroupByExpr, OrderByKind, Query, SelectItem, SetExpr};

use super::aggregate::{Accumulator, Aggregate};
use super::bind::{peel, unsupported, Binder};
use super::expression::Expression;
use super::value::{compare, key, truth};
use super::Input;

struct Group {
    keys: Vec<Value>,
    states: Vec<Accumulator>,
}

pub(in crate::handler) struct Plan {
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
    positions: RapidHashMap<Vec<Value>, usize>,
    groups: Vec<Group>,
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

    pub fn returns_no_rows(&self) -> bool {
        self.take == 0
    }

    pub fn bind(query: &Query, inputs: &[Input]) -> PgWireResult<Self> {
        Self::bind_mode(query, inputs, false)
    }

    pub fn describe(query: &Query, inputs: &[Input]) -> PgWireResult<Vec<FieldInfo>> {
        Ok(Self::bind_mode(query, inputs, true)?.fields)
    }

    fn bind_mode(query: &Query, inputs: &[Input], describe: bool) -> PgWireResult<Self> {
        let mut layers = vec![query];
        let mut query = query;
        while let SetExpr::Query(inner) = query.body.as_ref() {
            query = inner;
            layers.push(query);
        }
        let SetExpr::Select(select) = query.body.as_ref() else {
            return Err(unsupported("HAVING requires SELECT"));
        };
        let mut binder = Binder::new(inputs, describe);
        let mut output = Vec::new();
        for item in &select.projection {
            output.push(match item {
                SelectItem::ExprWithAlias { expr, alias } => (expr.clone(), alias.folded()),
                SelectItem::UnnamedExpr(expr) => (
                    expr.clone(),
                    match peel(expr) {
                        Expr::Identifier(ident) => ident.folded(),
                        Expr::CompoundIdentifier(parts) => parts.last().unwrap().folded(),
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
                Expr::Identifier(name)
                    if !inputs.iter().any(|input| input.field == name.folded()) =>
                {
                    let mut matching = output.iter().filter(|(_, alias)| *alias == name.folded());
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
        // Parentheses around a SELECT don't create a subquery in FROM.
        let mut offset = None;
        let mut limit = None;
        for query in layers.into_iter().rev() {
            if let Some(order_by) = &query.order_by {
                if !order.is_empty() {
                    return Err(super::super::pg_error(
                        "42601",
                        "multiple ORDER BY clauses not allowed".into(),
                    ));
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
                            .find(|(_, alias)| *alias == name.folded())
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
            if let Some(value) = &query.offset {
                if offset.replace(&value.value).is_some() {
                    return Err(super::super::pg_error(
                        "42601",
                        "multiple OFFSET clauses not allowed".into(),
                    ));
                }
            }
            if let Some(value) = &query.limit {
                if limit.replace(value).is_some() {
                    return Err(super::super::pg_error(
                        "42601",
                        "multiple LIMIT clauses not allowed".into(),
                    ));
                }
            }
        }
        let literal = |expression: &Expr| {
            expression
                .to_string()
                .parse::<usize>()
                .map_err(|_| unsupported("LIMIT and OFFSET require nonnegative integers"))
        };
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
            positions: RapidHashMap::new(),
            groups: Vec::new(),
        };
        if plan.keys.is_empty() {
            plan.new_group(Vec::new());
        }
        Ok(plan)
    }

    fn new_group(&mut self, keys: Vec<Value>) -> usize {
        let index = self.groups.len();
        self.positions.insert(keys.clone(), index);
        self.groups.push(Group {
            keys,
            states: (0..self.aggregates.len())
                .map(|_| Accumulator::default())
                .collect(),
        });
        index
    }

    pub fn push(&mut self, row: &[Value]) -> PgWireResult<()> {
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
        let index = self
            .positions
            .get(&keys)
            .copied()
            .unwrap_or_else(|| self.new_group(keys));
        for (aggregate, state) in self.aggregates.iter().zip(&mut self.groups[index].states) {
            aggregate.accumulate(state, row)?;
        }
        Ok(())
    }

    pub fn finish(self) -> PgWireResult<Response> {
        if self.returns_no_rows() {
            return Ok(Response::Query(QueryResponse::new(
                Arc::new(self.fields),
                stream::empty(),
            )));
        }
        let mut rows = Vec::new();
        let mut seen = RapidHashSet::default();
        for group in &self.groups {
            let values = self
                .aggregates
                .iter()
                .zip(&group.states)
                .map(|(aggregate, state)| aggregate.value(state))
                .collect::<Vec<_>>();
            if truth(&self.having.evaluate(&[], &group.keys, &values)?, "HAVING")? != Some(true) {
                continue;
            }
            let row = self
                .projection
                .iter()
                .map(|expression| expression.evaluate(&[], &group.keys, &values))
                .collect::<PgWireResult<Vec<_>>>()?;
            if self.distinct && !seen.insert(row.clone()) {
                continue;
            }
            let order = self
                .order
                .iter()
                .map(|(expression, _, _)| expression.evaluate(&[], &group.keys, &values))
                .collect::<PgWireResult<Vec<_>>>()?;
            rows.push((row, order));
        }
        if !self.order.is_empty() {
            let mut failure = None;
            rows.sort_by(|a, b| {
                for (index, (_, ascending, nulls_first)) in self.order.iter().enumerate() {
                    let (a, b) = (&a.1[index], &b.1[index]);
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
        }
        rows.truncate(self.skip.saturating_add(self.take));
        rows.drain(..self.skip.min(rows.len()));
        let schema = Arc::new(self.fields);
        let rows = rows
            .into_iter()
            .map(|(row, _)| {
                let mut encoder = DataRowEncoder::new(schema.clone());
                for (value, field) in row.iter().zip(schema.iter()) {
                    crate::encode::encode_value(&mut encoder, Some(value), field.datatype())?;
                }
                Ok(encoder.take_row())
            })
            .collect::<PgWireResult<Vec<_>>>()?;
        Ok(Response::Query(QueryResponse::new(
            schema,
            stream::iter(rows.into_iter().map(Ok)),
        )))
    }
}

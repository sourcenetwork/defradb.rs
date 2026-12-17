use std::ops::ControlFlow;

use sqlparser::ast::{
    visit_expressions, BinaryOperator, Expr, Ident, JoinConstraint, JoinOperator, OrderByKind,
    Query, SelectItem, SetExpr, TableFactor, UnaryOperator,
};

use crate::error::PgCompatError;

use super::aggregate;
use super::expr::{peel_nested, translate_order, translate_where};
use super::{table_name_only, AggregateExpr, FieldTypeMap, JoinClause, JoinType, SqlStatement};

pub(crate) fn has_joins(select: &sqlparser::ast::Select) -> bool {
    select.from.iter().any(|from| !from.joins.is_empty())
}

/// The joined SELECT a query body reduces to through parentheses, so Describe
/// answers what Execute would emit for `(SELECT ... JOIN ...) LIMIT $1`.
pub(crate) fn joined_select(body: &sqlparser::ast::SetExpr) -> Option<&sqlparser::ast::Select> {
    match body {
        sqlparser::ast::SetExpr::Select(select) if has_joins(select) => Some(select),
        sqlparser::ast::SetExpr::Query(inner) => joined_select(inner.body.as_ref()),
        _ => None,
    }
}

/// Keep invalid schemas until binding, so a predicate error still precedes a
/// bad join key. The diagnostic spelling must never participate in lookup.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JoinQualifier<T = String> {
    Table(T),
    UnknownSchema(String),
}

impl From<&str> for JoinQualifier {
    fn from(table: &str) -> Self {
        Self::Table(table.to_owned())
    }
}

impl JoinQualifier<&str> {
    fn into_owned(self) -> JoinQualifier {
        match self {
            Self::Table(name) => name.into(),
            Self::UnknownSchema(name) => JoinQualifier::UnknownSchema(name),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JoinField {
    pub table: Option<JoinQualifier>,
    pub field: String,
}

/// One SELECT item of a join query, before the binder resolves it to a source.
/// A quoted `"*"` is a name like any other, so the bare wildcard cannot share a
/// marker with it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JoinOutput {
    /// A column, qualified by a table occurrence or not.
    Field {
        table: Option<JoinQualifier>,
        field: String,
        alias: String,
    },
    /// A bare `*`: every occurrence in order, once per item.
    Wildcard,
    /// `occurrence.*`, named by an alias or by a table without one.
    QualifiedWildcard(JoinQualifier),
}

/// Describe can resolve the columns before parameters in WHERE or LIMIT are bound.
#[derive(Debug, PartialEq)]
pub(crate) struct JoinSelection {
    pub primary_table: String,
    pub primary_alias: String,
    pub joins: Vec<JoinClause>,
    pub output: Vec<JoinOutput>,
    pub group_columns: Vec<JoinField>,
    pub group_aggregates: Vec<(usize, AggregateExpr)>,
}

impl JoinSelection {
    pub(crate) fn sources(&self) -> impl Iterator<Item = (&str, &str)> {
        std::iter::once((self.primary_table.as_str(), self.primary_alias.as_str())).chain(
            self.joins
                .iter()
                .map(|join| (join.table_name.as_str(), join.alias.as_str())),
        )
    }
}

fn is_public(id: &Ident) -> bool {
    id.value == "public" || (id.quote_style.is_none() && id.value.eq_ignore_ascii_case("public"))
}

pub(crate) fn qualifier<'a, I>(parts: I) -> JoinQualifier<&'a str>
where
    I: Iterator<Item = &'a Ident> + Clone,
{
    let mut names = parts.clone();
    match (names.next(), names.next(), names.next()) {
        (Some(table), None, None) => JoinQualifier::Table(&table.value),
        (Some(schema), Some(table), None) if is_public(schema) => {
            JoinQualifier::Table(&table.value)
        }
        _ => JoinQualifier::UnknownSchema(
            parts
                .map(|id| id.value.as_str())
                .collect::<Vec<_>>()
                .join("."),
        ),
    }
}

fn collection_name(relation: &TableFactor) -> Result<String, PgCompatError> {
    match relation {
        TableFactor::Table { name, .. }
            if name.0.len() == 1
                || matches!(name.0.as_slice(), [schema, _] if schema.as_ident().is_some_and(is_public)) =>
        {
            Ok(table_name_only(name))
        }
        _ => super::extract_table_name(relation),
    }
}

pub(crate) fn join_selection(
    select: &sqlparser::ast::Select,
    query: &Query,
) -> Result<JoinSelection, PgCompatError> {
    // Describe and Execute must reject unsupported clauses before binding
    // any input. Even the innermost ordering can change an outer page.
    if matches!(query.body.as_ref(), SetExpr::Query(_)) {
        let mut level = query;
        loop {
            if level.order_by.is_some() || level.fetch.is_some() {
                return Err(PgCompatError::UnsupportedSql(
                    "ORDER BY or FETCH with parenthesized JOIN".into(),
                ));
            }
            let SetExpr::Query(inner) = level.body.as_ref() else {
                break;
            };
            level = inner;
        }
    } else if query.fetch.is_some() {
        return Err(PgCompatError::UnsupportedSql("FETCH with JOIN".into()));
    }
    let [from] = select.from.as_slice() else {
        return Err(PgCompatError::UnsupportedSql(
            "exactly one FROM table is required".into(),
        ));
    };
    if select.distinct.is_some() {
        return Err(PgCompatError::UnsupportedSql(
            "DISTINCT on a JOIN is not supported".into(),
        ));
    }
    let primary_table = collection_name(&from.relation)?;
    let primary_alias = extract_alias(&from.relation)
        .unwrap_or(&primary_table)
        .to_owned();
    let mut joins: Vec<JoinClause> = Vec::with_capacity(from.joins.len());
    for input in &from.joins {
        let join = parse_join_clause(input)?;
        // Bare repeats can contribute multiple wildcard slots, but an
        // explicit alias must identify exactly one occurrence.
        let explicit = extract_alias(&input.relation).is_some();
        let prior = std::iter::once((&from.relation, &primary_alias)).chain(
            from.joins
                .iter()
                .zip(&joins)
                .map(|(input, join)| (&input.relation, &join.alias)),
        );
        for (relation, name) in prior {
            if name == &join.alias && (explicit || extract_alias(relation).is_some()) {
                return Err(PgCompatError::UnsupportedSql(
                    "JOIN inputs require distinct names".into(),
                ));
            }
        }
        joins.push(join);
    }
    let group_columns = match &select.group_by {
        sqlparser::ast::GroupByExpr::Expressions(exprs, _) => exprs
            .iter()
            .map(join_field)
            .collect::<Result<Vec<_>, _>>()?,
        sqlparser::ast::GroupByExpr::All(_) => {
            return Err(PgCompatError::UnsupportedSql(
                "GROUP BY ALL with JOIN".into(),
            ));
        }
    };
    let mut group_aggregates = Vec::new();
    let mut output = Vec::new();
    for (index, item) in select.projection.iter().enumerate() {
        match item {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                let alias = match item {
                    SelectItem::ExprWithAlias { alias, .. } => Some(alias.value.clone()),
                    _ => None,
                };
                if !group_columns.is_empty() {
                    if let Some(mut aggregate) = aggregate::parse_aggregate_function(expr) {
                        if let Some(alias) = alias {
                            aggregate.alias = alias;
                        }
                        group_aggregates.push((index, aggregate));
                        continue;
                    }
                }
                let JoinField { table, field } = join_field(expr)?;
                let alias = alias.unwrap_or_else(|| field.clone());
                output.push(JoinOutput::Field {
                    table,
                    field,
                    alias,
                });
            }
            SelectItem::Wildcard(_) => {
                // One item per star: each bare star spans every occurrence once.
                output.push(JoinOutput::Wildcard);
            }
            SelectItem::QualifiedWildcard(kind, _) => {
                let tbl_name = match kind {
                    sqlparser::ast::SelectItemQualifiedWildcardKind::ObjectName(name) => {
                        qualifier(name.0.iter().filter_map(|part| part.as_ident())).into_owned()
                    }
                    _ => {
                        return Err(PgCompatError::UnsupportedSql(
                            "expected a table wildcard".into(),
                        ))
                    }
                };
                output.push(JoinOutput::QualifiedWildcard(tbl_name));
            }
        }
    }

    Ok(JoinSelection {
        primary_table,
        primary_alias,
        joins,
        output,
        group_columns,
        group_aggregates,
    })
}

// An outer page can only skip or take rows left by the inner one.
fn join_window(query: &Query) -> Result<(usize, Option<usize>), PgCompatError> {
    let (mut offset, mut limit) = match query.body.as_ref() {
        SetExpr::Query(inner) => join_window(inner)?,
        _ => (0, None),
    };
    let bound = |expr: &Expr| {
        super::catalog::bind::window_value(expr).ok_or_else(|| {
            PgCompatError::UnsupportedSql(format!("unsupported LIMIT/OFFSET expression: {expr}"))
        })
    };
    if let Some(skip) = &query.offset {
        let mut skip = bound(&skip.value)?;
        if let Some(remaining) = &mut limit {
            skip = skip.min(*remaining);
            *remaining -= skip;
        }
        offset = offset.saturating_add(skip);
    }
    if let Some(take) = &query.limit {
        let take = bound(take)?;
        limit = Some(limit.map_or(take, |remaining| remaining.min(take)));
    }
    Ok((offset, limit))
}

pub(crate) fn translate_join(
    mut selection: JoinSelection,
    predicate: Option<&Expr>,
    query: &sqlparser::ast::Query,
    types: Option<&FieldTypeMap>,
    joined_types: &[FieldTypeMap],
) -> Result<SqlStatement, PgCompatError> {
    let mut filter = None;
    if let Some(predicate) = predicate {
        bind_filters(&mut selection, predicate, types, joined_types, &mut filter)?;
    }

    let order = if let Some(order_by) = &query.order_by {
        match order_by {
            sqlparser::ast::OrderBy {
                kind: OrderByKind::Expressions(exprs),
                ..
            } if !exprs.is_empty() => Some(translate_order(exprs)?),
            _ => None,
        }
    } else {
        None
    };

    let (skip, take) = join_window(query)?;
    let limit = take.map(|n| n.to_string());
    let offset = (skip != 0).then(|| skip.to_string());

    Ok(SqlStatement::Join {
        selection,
        filter,
        order,
        limit,
        offset,
    })
}

fn parse_join_clause(join: &sqlparser::ast::Join) -> Result<JoinClause, PgCompatError> {
    let table_name = collection_name(&join.relation)?;
    let alias = extract_alias(&join.relation)
        .unwrap_or(&table_name)
        .to_owned();
    let (join_type, constraint) = match &join.join_operator {
        JoinOperator::Join(on) | JoinOperator::Inner(on) => (JoinType::Inner, on),
        JoinOperator::LeftOuter(constraint) | JoinOperator::Left(constraint) => {
            (JoinType::Left, constraint)
        }
        other => {
            return Err(PgCompatError::UnsupportedSql(format!(
                "unsupported JOIN type: {:?}",
                other
            )))
        }
    };

    let (left, right) = parse_join_on(constraint)?;

    Ok(JoinClause {
        table_name,
        alias,
        filter: None,
        join_type,
        left,
        right,
    })
}

fn parse_join_on(constraint: &JoinConstraint) -> Result<(JoinField, JoinField), PgCompatError> {
    match constraint {
        JoinConstraint::On(expr) => match peel_nested(expr) {
            // The walker only matches equal keys, so another operator would
            // return rows the predicate rejects.
            Expr::BinaryOp {
                left,
                op: BinaryOperator::Eq,
                right,
            } => Ok((join_field(left)?, join_field(right)?)),
            _ => Err(PgCompatError::UnsupportedSql(
                "only simple ON conditions supported".into(),
            )),
        },
        _ => Err(PgCompatError::UnsupportedSql(
            "only ON clause supported in JOIN".into(),
        )),
    }
}

fn join_field(expr: &Expr) -> Result<JoinField, PgCompatError> {
    match peel_nested(expr) {
        Expr::Identifier(ident) => Ok(JoinField {
            table: None,
            field: ident.value.clone(),
        }),
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => Ok(JoinField {
            table: Some(qualifier(parts[..parts.len() - 1].iter()).into_owned()),
            field: parts[parts.len() - 1].value.clone(),
        }),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "expected column, got: {expr}"
        ))),
    }
}

fn extract_alias(table: &TableFactor) -> Option<&str> {
    match table {
        TableFactor::Table { alias, .. } => alias.as_ref().map(|a| a.name.value.as_str()),
        _ => None,
    }
}

/// Only a rejecting conjunct on the same input can make it safe to push
/// a null test through a LEFT JOIN.
fn bind_filters(
    selection: &mut JoinSelection,
    predicate: &Expr,
    types: Option<&FieldTypeMap>,
    joined_types: &[FieldTypeMap],
    primary: &mut Option<String>,
) -> Result<(), PgCompatError> {
    let mut filters = JoinFilters {
        selection,
        types,
        joined_types,
        primary,
        needs_match: Vec::new(),
    };
    filters.bind(predicate)?;
    if filters
        .needs_match
        .iter()
        .any(|&index| filters.selection.joins[index].join_type == JoinType::Left)
    {
        return Err(PgCompatError::UnsupportedSql(
            "LEFT JOIN null tests require post-join filtering".into(),
        ));
    }
    Ok(())
}

/// Would WHERE keep an unmatched right input? Push NOT through AND/OR so
/// UNKNOWN comparisons never pass, even under negation.
fn matches_null_row(expr: &Expr, negated: bool) -> bool {
    match peel_nested(expr) {
        Expr::UnaryOp {
            op: UnaryOperator::Not,
            expr,
        } => matches_null_row(expr, !negated),
        Expr::BinaryOp {
            left,
            op: op @ (BinaryOperator::And | BinaryOperator::Or),
            right,
        } => {
            if matches!(op, BinaryOperator::And) ^ negated {
                matches_null_row(left, negated) && matches_null_row(right, negated)
            } else {
                matches_null_row(left, negated) || matches_null_row(right, negated)
            }
        }
        Expr::IsNull(_) => !negated,
        Expr::IsNotNull(_) => negated,
        _ => false,
    }
}

// Keep the literal type and the filter on the same table occurrence.
struct JoinFilters<'query> {
    selection: &'query mut JoinSelection,
    types: Option<&'query FieldTypeMap>,
    joined_types: &'query [FieldTypeMap],
    primary: &'query mut Option<String>,
    needs_match: Vec<usize>,
}

impl JoinFilters<'_> {
    fn qualified_source(&self, name: &str) -> Option<usize> {
        let by_alias = self.selection.sources().any(|(_, alias)| alias == name);
        let mut matches = self
            .selection
            .sources()
            .enumerate()
            .filter(|(_, (table, alias))| {
                if by_alias {
                    *alias == name
                } else {
                    *table == name
                }
            });
        let (index, _) = matches.next()?;
        matches.next().is_none().then_some(index)
    }

    fn unqualified_source(&self, field: &str) -> Option<usize> {
        let mut matches = std::iter::once(self.types)
            .chain(self.joined_types.iter().map(Some))
            .enumerate()
            .filter(|(_, types)| types.is_some_and(|fields| fields.contains_key(field)));
        // As for projection, let the primary collection report an unknown field.
        let index = matches.next().map_or(0, |(index, _)| index);
        matches.next().is_none().then_some(index)
    }

    fn bind(&mut self, expr: &Expr) -> Result<(), PgCompatError> {
        let expr = peel_nested(expr);
        if let Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } = expr
        {
            self.bind(left)?;
            return self.bind(right);
        }

        // A disjunction cannot be distributed between separate fetches.
        let mut owner = None;
        let result = visit_expressions(expr, |part| {
            let source = match part {
                Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
                    match qualifier(parts[..parts.len() - 1].iter()) {
                        JoinQualifier::Table(table) => self.qualified_source(table),
                        JoinQualifier::UnknownSchema(_) => None,
                    }
                }
                Expr::Identifier(name) => self.unqualified_source(&name.value),
                _ => return ControlFlow::Continue(()),
            };
            let Some(source) = source else {
                return ControlFlow::Break(());
            };
            if owner
                .replace(source)
                .is_some_and(|previous| previous != source)
            {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        if result.is_break() {
            return Err(PgCompatError::UnsupportedSql(
                "JOIN predicate must identify one input".into(),
            ));
        }

        let joined = owner.and_then(|source| source.checked_sub(1));
        if let Some(index) = joined {
            let join = &mut self.selection.joins[index];
            if join.join_type == JoinType::Left {
                if matches_null_row(expr, false) {
                    self.needs_match.push(index);
                } else {
                    join.join_type = JoinType::Inner;
                }
            }
        }
        let (target, types) = match joined {
            Some(index) => (
                &mut self.selection.joins[index].filter,
                self.joined_types.get(index),
            ),
            None => (&mut *self.primary, self.types),
        };
        let filter = translate_where(expr, types)?;
        *target = Some(match target.take() {
            Some(previous) => format!("_and: [{{{previous}}}, {{{filter}}}]"),
            None => filter,
        });
        Ok(())
    }
}

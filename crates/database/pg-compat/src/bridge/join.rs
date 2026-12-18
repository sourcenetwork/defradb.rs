use sqlparser::ast::{
    BinaryOperator, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, JoinConstraint,
    JoinOperator, OrderByKind, SelectItem, TableFactor,
};

use crate::error::PgCompatError;

use super::aggregate;
use super::expr::{translate_limit_expr, translate_order, translate_where};
use super::{extract_table_name, AggregateExpr, JoinClause, JoinType, SqlStatement};

pub(crate) fn has_joins(select: &sqlparser::ast::Select) -> bool {
    !select.from.is_empty() && !select.from[0].joins.is_empty()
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

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JoinField {
    pub table: Option<String>,
    pub field: String,
}

/// One SELECT item of a join query, before the binder resolves it to a source.
/// A quoted `"*"` is a name like any other, so the bare wildcard cannot share a
/// marker with it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JoinOutput {
    /// A column, qualified by a table occurrence or not.
    Field {
        table: Option<String>,
        field: String,
        alias: String,
    },
    /// A bare `*`: every occurrence in order, once per item.
    Wildcard,
    /// `occurrence.*`, named by an alias or by a table without one.
    QualifiedWildcard(String),
}

/// Describe can resolve the columns before parameters in WHERE or LIMIT are bound.
#[derive(Debug, PartialEq)]
pub(crate) struct JoinSelection {
    pub primary_table: String,
    pub primary_alias: String,
    pub joins: Vec<JoinClause>,
    pub output: Vec<JoinOutput>,
    pub group_columns: Vec<JoinField>,
    pub group_aggregates: Vec<(usize, JoinAggregate)>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct JoinAggregate {
    pub table: Option<String>,
    pub aggregate: AggregateExpr,
}

pub(crate) fn join_selection(
    select: &sqlparser::ast::Select,
) -> Result<JoinSelection, PgCompatError> {
    let primary_table = extract_table_name(&select.from[0].relation)?;
    let primary_alias = extract_alias(&select.from[0].relation).unwrap_or(primary_table.clone());

    let joins = select.from[0]
        .joins
        .iter()
        .map(parse_join_clause)
        .collect::<Result<_, _>>()?;
    let group_columns = match &select.group_by {
        sqlparser::ast::GroupByExpr::Expressions(exprs, _)
            if aggregate::is_aggregate_query(select) =>
        {
            exprs.iter().map(join_field).collect::<Result<_, _>>()?
        }
        _ => Vec::new(),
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
                        let table = aggregate_table(expr)?;
                        if let Some(alias) = alias {
                            aggregate.alias = alias;
                        }
                        group_aggregates.push((index, JoinAggregate { table, aggregate }));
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
                    sqlparser::ast::SelectItemQualifiedWildcardKind::ObjectName(name) => name
                        .0
                        .last()
                        .and_then(|p| p.as_ident())
                        .map(|i| i.value.clone())
                        .unwrap_or_default(),
                    _ => String::new(),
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

fn aggregate_table(expr: &Expr) -> Result<Option<String>, PgCompatError> {
    let Expr::Function(function) = expr else {
        return Ok(None);
    };
    let FunctionArguments::List(arguments) = &function.args else {
        return Ok(None);
    };
    let Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(argument))) = arguments.args.first() else {
        return Ok(None);
    };
    match argument {
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
            Ok(parts.get(parts.len() - 2).map(|part| part.value.clone()))
        }
        _ => Ok(None),
    }
}

pub(super) fn translate_join(
    select: &sqlparser::ast::Select,
    query: &sqlparser::ast::Query,
) -> Result<SqlStatement, PgCompatError> {
    let selection = join_selection(select)?;
    let filter = select.selection.as_ref().map(translate_where).transpose()?;

    let order = if let Some(ref order_by) = query.order_by {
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

    let limit = query.limit.as_ref().map(translate_limit_expr).transpose()?;

    let offset = query
        .offset
        .as_ref()
        .map(|o| translate_limit_expr(&o.value))
        .transpose()?;

    Ok(SqlStatement::Join {
        selection,
        filter,
        order,
        limit,
        offset,
    })
}

fn parse_join_clause(join: &sqlparser::ast::Join) -> Result<JoinClause, PgCompatError> {
    let (table_name, alias) = match &join.relation {
        TableFactor::Table { name, alias, .. } => {
            let table_name = name
                .0
                .iter()
                .rev()
                .find_map(|p| p.as_ident().map(|i| i.value.clone()))
                .unwrap_or_default();
            let alias = alias
                .as_ref()
                .map(|a| a.name.value.clone())
                .unwrap_or_else(|| table_name.clone());
            (table_name, alias)
        }
        _ => {
            return Err(PgCompatError::UnsupportedSql(
                "only simple table references in JOIN".into(),
            ))
        }
    };

    let join_type = match &join.join_operator {
        JoinOperator::Inner(constraint) => (JoinType::Inner, constraint),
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

    let (left, right) = parse_join_on(join_type.1)?;

    Ok(JoinClause {
        table_name,
        alias,
        join_type: join_type.0,
        left,
        right,
    })
}

fn parse_join_on(constraint: &JoinConstraint) -> Result<(JoinField, JoinField), PgCompatError> {
    match constraint {
        JoinConstraint::On(expr) => match expr {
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
    match expr {
        Expr::Identifier(ident) => Ok(JoinField {
            table: None,
            field: ident.value.clone(),
        }),
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => Ok(JoinField {
            table: Some(parts[parts.len() - 2].value.clone()),
            field: parts[parts.len() - 1].value.clone(),
        }),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "expected column, got: {expr}"
        ))),
    }
}

fn extract_alias(table: &TableFactor) -> Option<String> {
    match table {
        TableFactor::Table { alias, .. } => alias.as_ref().map(|a| a.name.value.clone()),
        _ => None,
    }
}

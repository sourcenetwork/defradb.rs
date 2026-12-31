use sqlparser::ast::{
    BinaryOperator, DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArguments, GroupByExpr, SelectItem, UnaryOperator, Value,
};

use crate::error::PgCompatError;

use super::expr::{expr_to_field_name, peel_nested, translate_where, typed_graphql_value};
use super::{
    extract_table_name, AggFunc, AggregateExpr, ConstantArgument, FieldTypeMap, HavingOp,
    HavingPredicate, SqlStatement,
};

pub(super) fn is_aggregate_query(select: &sqlparser::ast::Select) -> bool {
    select.projection.iter().any(|item| match item {
        SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
            aggregate_function(expr).is_some()
        }
        _ => false,
    })
}

pub(super) fn has_group_by(select: &sqlparser::ast::Select) -> bool {
    !matches!(select.group_by, GroupByExpr::Expressions(ref exprs, _) if exprs.is_empty())
        && !matches!(select.group_by, GroupByExpr::All(_))
}

pub(super) fn translate_aggregate(
    select: &sqlparser::ast::Select,
    _query: &sqlparser::ast::Query,
    types: Option<&FieldTypeMap>,
) -> Result<SqlStatement, PgCompatError> {
    let table_name = if select.from.is_empty() {
        return Err(PgCompatError::UnsupportedSql(
            "aggregate query requires FROM".into(),
        ));
    } else {
        extract_table_name(&select.from[0].relation)?
    };

    let mut aggregates = Vec::new();
    for (idx, item) in select.projection.iter().enumerate() {
        let (expr, alias) = match item {
            SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias.value.clone())),
            SelectItem::UnnamedExpr(expr) => (expr, None),
            _ => {
                return Err(PgCompatError::UnsupportedSql(format!(
                    "unsupported SELECT item: {item}"
                )))
            }
        };

        let mut agg = parse_aggregate_function(expr)?.ok_or_else(|| {
            PgCompatError::UnsupportedSql(format!("unsupported SELECT expression: {expr}"))
        })?;
        if agg.distinct && agg.func != AggFunc::Count {
            return Err(unsupported_distinct());
        }
        if let Some(a) = alias {
            agg.alias = a;
        } else if agg.alias.is_empty() {
            agg.alias = format!("agg_{}", idx);
        }
        aggregates.push(agg);
    }

    if aggregates.is_empty() {
        return Err(PgCompatError::UnsupportedSql(
            "no aggregate functions found".into(),
        ));
    }

    let filter = select
        .selection
        .as_ref()
        .map(|sel| translate_where(sel, types))
        .transpose()?;

    Ok(SqlStatement::Aggregate {
        table_name,
        aggregates,
        filter,
    })
}

pub(super) fn translate_group_by(
    select: &sqlparser::ast::Select,
    _query: &sqlparser::ast::Query,
    types: Option<&FieldTypeMap>,
) -> Result<SqlStatement, PgCompatError> {
    let table_name = if select.from.is_empty() {
        return Err(PgCompatError::UnsupportedSql(
            "GROUP BY query requires FROM".into(),
        ));
    } else {
        extract_table_name(&select.from[0].relation)?
    };

    let group_columns = match &select.group_by {
        GroupByExpr::Expressions(exprs, _) => {
            let mut cols = Vec::new();
            for expr in exprs {
                cols.push(expr_to_field_name(expr)?);
            }
            cols
        }
        _ => vec![],
    };

    let mut aggregates = Vec::new();
    let mut non_agg_columns = Vec::new();

    for (idx, item) in select.projection.iter().enumerate() {
        let (expr, alias) = match item {
            SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias.value.clone())),
            SelectItem::UnnamedExpr(expr) => (expr, None),
            _ => {
                return Err(PgCompatError::UnsupportedSql(format!(
                    "unsupported SELECT item: {item}"
                )))
            }
        };

        let aggregate = if select.having.is_some() {
            parse_having_aggregate(expr)?
                .map(|(func, field)| aggregate_expr(func, field.map(str::to_owned), false))
        } else {
            parse_aggregate_function(expr)?
        };
        if let Some(mut agg) = aggregate {
            if agg.distinct || agg.constant == Some(ConstantArgument::Distinct) {
                return Err(unsupported_distinct());
            }
            if let Some(a) = alias {
                agg.alias = a;
            } else if agg.alias.is_empty() {
                agg.alias = format!("agg_{}", idx);
            }
            aggregates.push(agg);
        } else if let Some(column) = projected_column(expr) {
            let field = expr_to_field_name(column)?;
            non_agg_columns.push(alias.unwrap_or(field));
        } else {
            return Err(PgCompatError::UnsupportedSql(format!(
                "unsupported SELECT expression: {expr}"
            )));
        }
    }

    let filter = select
        .selection
        .as_ref()
        .map(|sel| translate_where(sel, types))
        .transpose()?;

    let having_filter = select
        .having
        .as_ref()
        .map(|expr| translate_having(expr, &aggregates))
        .transpose()?;

    Ok(SqlStatement::GroupBy {
        table_name,
        group_columns,
        aggregates,
        non_agg_columns,
        filter,
        having_filter,
    })
}

/// The column a projected expression names, through the parentheses and casts
/// around it.
fn projected_column(mut expr: &Expr) -> Option<&Expr> {
    while let Expr::Nested(inner) | Expr::Cast { expr: inner, .. } = expr {
        expr = inner;
    }
    matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_)).then_some(expr)
}

pub(super) fn aggregate_function(expr: &Expr) -> Option<(AggFunc, &Function)> {
    let Expr::Function(func) = peel_nested(expr) else {
        return None;
    };
    let kind = match func.name.to_string().to_lowercase().as_str() {
        "count" => AggFunc::Count,
        "sum" => AggFunc::Sum,
        "avg" => AggFunc::Avg,
        "min" => AggFunc::Min,
        "max" => AggFunc::Max,
        _ => return None,
    };
    Some((kind, func))
}

fn parse_aggregate_function(expr: &Expr) -> Result<Option<AggregateExpr>, PgCompatError> {
    let Some((kind, func)) = aggregate_function(expr) else {
        return Ok(None);
    };
    if has_function_modifiers(func) {
        return Err(PgCompatError::UnsupportedSql(
            "aggregates do not support function modifiers".into(),
        ));
    }
    let invalid_args = || {
        PgCompatError::UnsupportedSql("aggregates require one column argument or COUNT(*)".into())
    };
    let (field, distinct, constant) = match &func.args {
        FunctionArguments::List(args) => {
            let distinct = args.duplicate_treatment == Some(DuplicateTreatment::Distinct);
            match args.args.as_slice() {
                [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)] if kind == AggFunc::Count => {
                    (None, distinct, None)
                }
                [FunctionArg::Unnamed(FunctionArgExpr::Expr(expr))] => {
                    let expr = peel_nested(expr);
                    if matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
                        (Some(expr_to_field_name(expr)?), distinct, None)
                    } else if let Some(constant) = aggregate_constant(expr, distinct) {
                        if kind != AggFunc::Count {
                            return Err(PgCompatError::UnsupportedSql(
                                "only COUNT accepts a constant argument; other aggregates require a column"
                                    .into(),
                            ));
                        }
                        (None, false, Some(constant))
                    } else {
                        return Err(invalid_args());
                    }
                }
                _ => return Err(invalid_args()),
            }
        }
        FunctionArguments::None | FunctionArguments::Subquery(_) => return Err(invalid_args()),
    };
    let mut agg = aggregate_expr(kind, field, distinct);
    agg.constant = constant;
    Ok(Some(agg))
}

/// A parenthesized or cast literal that an aggregate argument can represent.
fn aggregate_constant(expr: &Expr, distinct: bool) -> Option<ConstantArgument> {
    typed_graphql_value(expr, None).ok()?;
    let mut literal = peel_nested(expr);
    while let Expr::Cast { expr, .. } | Expr::UnaryOp { expr, .. } = literal {
        literal = peel_nested(expr);
    }
    let Expr::Value(value) = literal else {
        return None;
    };
    Some(match (&value.value, distinct) {
        (Value::Null, _) => ConstantArgument::Null,
        (_, true) => ConstantArgument::Distinct,
        (_, false) => ConstantArgument::NonNull,
    })
}

fn unsupported_distinct() -> PgCompatError {
    PgCompatError::UnsupportedSql(
        "DISTINCT is only supported for ungrouped COUNT aggregates".into(),
    )
}

pub(super) fn aggregate_expr(
    func: AggFunc,
    field: Option<String>,
    distinct: bool,
) -> AggregateExpr {
    let column = field.as_deref().unwrap_or("all");
    let alias = match func {
        AggFunc::Count => "count".to_string(),
        AggFunc::Sum => format!("sum_{column}"),
        AggFunc::Avg => format!("avg_{column}"),
        AggFunc::Min => format!("min_{column}"),
        AggFunc::Max => format!("max_{column}"),
    };
    AggregateExpr {
        func,
        field,
        alias,
        distinct,
        constant: None,
    }
}

pub(super) fn has_function_modifiers(func: &Function) -> bool {
    func.uses_odbc_syntax
        || !matches!(func.parameters, FunctionArguments::None)
        || func.filter.is_some()
        || func.null_treatment.is_some()
        || func.over.is_some()
        || !func.within_group.is_empty()
        || matches!(&func.args, FunctionArguments::List(args) if !args.clauses.is_empty())
}
// Unlike the legacy aggregate parser, this only accepts AST shapes that the
// grouped result can represent without losing arguments or modifiers.
fn parse_having_aggregate(expr: &Expr) -> Result<Option<(AggFunc, Option<&str>)>, PgCompatError> {
    let Some((kind, func)) = aggregate_function(peel_nested(expr)) else {
        return Ok(None);
    };
    if has_function_modifiers(func) {
        return Err(unsupported_having_modifiers());
    }

    let invalid_args = || {
        PgCompatError::UnsupportedSql(
            "HAVING aggregates require one column argument or COUNT(*)".into(),
        )
    };
    let FunctionArguments::List(args) = &func.args else {
        return Err(invalid_args());
    };
    if args.duplicate_treatment.is_some() {
        return Err(unsupported_having_modifiers());
    }
    let field = match args.args.as_slice() {
        [FunctionArg::Unnamed(FunctionArgExpr::Wildcard)] if kind == AggFunc::Count => None,
        [FunctionArg::Unnamed(FunctionArgExpr::Expr(expr))] => {
            let column = match peel_nested(expr) {
                Expr::Identifier(ident) => ident,
                Expr::CompoundIdentifier(parts) => parts.last().ok_or_else(invalid_args)?,
                _ => return Err(invalid_args()),
            };
            Some(super::graphql_name(&column.value)?)
        }
        _ => return Err(invalid_args()),
    };
    Ok(Some((kind, field)))
}

fn unsupported_having_modifiers() -> PgCompatError {
    PgCompatError::UnsupportedSql("HAVING aggregates do not support function modifiers".into())
}

fn translate_having(
    expr: &Expr,
    aggregates: &[AggregateExpr],
) -> Result<HavingPredicate, PgCompatError> {
    use BinaryOperator::*;
    match expr {
        Expr::BinaryOp { left, op, right } => {
            let comparison = match op {
                And | Or => {
                    let children = Box::new((
                        translate_having(left, aggregates)?,
                        translate_having(right, aggregates)?,
                    ));
                    return Ok(if *op == And {
                        HavingPredicate::And(children)
                    } else {
                        HavingPredicate::Or(children)
                    });
                }
                Eq => HavingOp::Eq,
                NotEq => HavingOp::Ne,
                Gt => HavingOp::Gt,
                GtEq => HavingOp::Ge,
                Lt => HavingOp::Lt,
                LtEq => HavingOp::Le,
                _ => {
                    return Err(PgCompatError::UnsupportedSql(format!(
                        "unsupported HAVING operator: {op}"
                    )))
                }
            };
            let (func, field) = parse_having_aggregate(left)?.ok_or_else(|| {
                PgCompatError::UnsupportedSql("HAVING requires an aggregate on the left".into())
            })?;
            // Grouped GraphQL returns one result key per aggregate function.
            let mut projected = aggregates.iter().filter(|agg| agg.func == func);
            if !projected
                .next()
                .is_some_and(|agg| agg.field.as_deref() == field)
                || projected.next().is_some()
            {
                return Err(PgCompatError::UnsupportedSql(format!(
                    "HAVING aggregate must match a uniquely projected function: {left}"
                )));
            }
            let (operand, sign) = match right.as_ref() {
                Expr::UnaryOp {
                    op: UnaryOperator::Minus,
                    expr,
                } => (expr.as_ref(), -1.0),
                Expr::UnaryOp {
                    op: UnaryOperator::Plus,
                    expr,
                } => (expr.as_ref(), 1.0),
                expr => (expr, 1.0),
            };
            let threshold = match operand {
                Expr::Value(value) => match &value.value {
                    Value::Number(number, _) => number.parse::<f64>().ok(),
                    _ => None,
                },
                _ => None,
            }
            .filter(|number| number.is_finite())
            .ok_or_else(|| {
                PgCompatError::UnsupportedSql(
                    "HAVING requires a finite numeric literal on the right".into(),
                )
            })? * sign;
            Ok(HavingPredicate::Compare(func, comparison, threshold))
        }
        Expr::Nested(inner) => translate_having(inner, aggregates),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported HAVING expression: {expr}"
        ))),
    }
}

use schema::ScalarKind;
use serde_json::Value as JsonValue;
use sqlparser::ast::{BinaryOperator, Expr, OrderByExpr, SelectItem, Value};

use crate::error::PgCompatError;

use super::SqlStatement;

pub(crate) fn translate_where(expr: &Expr) -> Result<String, PgCompatError> {
    where_filter(expr)
}

pub(super) fn bind_where(expr: &Expr) -> Result<JsonValue, PgCompatError> {
    where_filter(expr)
}

// Keep one SQL operator walk for inline GraphQL and typed filter variables.
trait WhereFilter: Sized {
    fn literal(expr: &Expr) -> Result<Self, PgCompatError>;
    fn null() -> Self;
    fn list(values: Vec<Self>) -> Self;
    fn compare(field: &str, op: &str, value: Self) -> Self;
    fn combine(op: &str, left: Self, right: Self) -> Self;
    fn negate(inner: Self) -> Self;
}

impl WhereFilter for String {
    fn literal(expr: &Expr) -> Result<Self, PgCompatError> {
        expr_to_graphql_value(expr)
    }

    fn null() -> Self {
        "null".into()
    }

    fn list(values: Vec<Self>) -> Self {
        format!("[{}]", values.join(", "))
    }

    fn compare(field: &str, op: &str, value: Self) -> Self {
        format!("{field}: {{{op}: {value}}}")
    }

    fn combine(op: &str, left: Self, right: Self) -> Self {
        format!("{op}: [{{{left}}}, {{{right}}}]")
    }

    fn negate(inner: Self) -> Self {
        format!("_not: {{{inner}}}")
    }
}

fn member(name: &str, value: JsonValue) -> JsonValue {
    JsonValue::Object([(name.to_owned(), value)].into_iter().collect())
}

impl WhereFilter for JsonValue {
    fn literal(expr: &Expr) -> Result<Self, PgCompatError> {
        bind_literal(expr, false)
    }

    fn null() -> Self {
        Self::Null
    }

    fn list(values: Vec<Self>) -> Self {
        Self::Array(values)
    }

    fn compare(field: &str, op: &str, value: Self) -> Self {
        member(field, member(op, value))
    }

    fn combine(op: &str, left: Self, right: Self) -> Self {
        member(op, Self::Array(vec![left, right]))
    }

    fn negate(inner: Self) -> Self {
        member("_not", inner)
    }
}

fn bind_literal(expr: &Expr, negative: bool) -> Result<JsonValue, PgCompatError> {
    match expr {
        Expr::Cast { expr, .. } => bind_literal(expr, negative),
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Minus,
            expr,
        } => bind_literal(expr, !negative),
        Expr::Value(v) => match &v.value {
            Value::Number(n, _) => {
                // Apply the sign before parsing so i64::MIN remains an integer.
                let signed;
                let literal = if negative {
                    signed = format!("-{n}");
                    signed.as_str()
                } else {
                    n.as_str()
                };
                // serde_json falls back to a rounded f64 for integers that
                // do not fit its signed or unsigned representation.
                if !n.contains(['.', 'e', 'E']) {
                    return if negative {
                        literal.parse::<i64>().map(JsonValue::from)
                    } else {
                        literal.parse::<u64>().map(JsonValue::from)
                    }
                    .map_err(|_| {
                        PgCompatError::UnsupportedSql("DELETE filter integer out of range".into())
                    });
                }
                literal
                    .parse()
                    .map(JsonValue::Number)
                    .map_err(|_| PgCompatError::UnsupportedSql(format!("invalid number: {expr}")))
            }
            _ if negative => Err(PgCompatError::UnsupportedSql(format!(
                "expected number: {expr}"
            ))),
            Value::SingleQuotedString(s) | Value::DoubleQuotedString(s) => {
                Ok(JsonValue::String(s.clone()))
            }
            Value::Boolean(b) => Ok(JsonValue::Bool(*b)),
            Value::Null => Ok(JsonValue::Null),
            other => Err(PgCompatError::UnsupportedSql(format!(
                "unsupported value: {other}"
            ))),
        },
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported value expression: {expr}"
        ))),
    }
}

fn where_filter<F>(expr: &Expr) -> Result<F, PgCompatError>
where
    F: WhereFilter,
{
    match expr {
        Expr::BinaryOp { left, op, right } => match op {
            BinaryOperator::And | BinaryOperator::Or => {
                let op = if *op == BinaryOperator::And {
                    "_and"
                } else {
                    "_or"
                };
                Ok(F::combine(op, where_filter(left)?, where_filter(right)?))
            }
            _ => Ok(F::compare(
                &expr_to_field_name(left)?,
                sql_op_to_graphql(op)?,
                F::literal(right)?,
            )),
        },
        Expr::Nested(inner) => where_filter(inner),
        Expr::IsNull(inner) | Expr::IsNotNull(inner) => {
            let op = if matches!(expr, Expr::IsNull(_)) {
                "_eq"
            } else {
                "_ne"
            };
            Ok(F::compare(&expr_to_field_name(inner)?, op, F::null()))
        }
        Expr::InList {
            expr: inner,
            list,
            negated,
        } => {
            let field = expr_to_field_name(inner)?;
            let values = list.iter().map(F::literal).collect::<Result<_, _>>()?;
            let op = if *negated { "_nin" } else { "_in" };
            Ok(F::compare(&field, op, F::list(values)))
        }
        Expr::Like {
            expr: inner,
            pattern,
            negated,
            ..
        }
        | Expr::ILike {
            expr: inner,
            pattern,
            negated,
            ..
        } => {
            let op = match (matches!(expr, Expr::ILike { .. }), *negated) {
                (false, false) => "_like",
                (false, true) => "_nlike",
                (true, false) => "_ilike",
                (true, true) => "_nilike",
            };
            Ok(F::compare(
                &expr_to_field_name(inner)?,
                op,
                F::literal(pattern)?,
            ))
        }
        Expr::Between {
            expr: inner,
            negated,
            low,
            high,
        } => {
            let field = expr_to_field_name(inner)?;
            let (op, lower, upper) = if *negated {
                ("_or", "_lt", "_gt")
            } else {
                ("_and", "_ge", "_le")
            };
            Ok(F::combine(
                op,
                F::compare(&field, lower, F::literal(low)?),
                F::compare(&field, upper, F::literal(high)?),
            ))
        }
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Not,
            expr: inner,
        } => Ok(F::negate(where_filter(inner)?)),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported WHERE expression: {expr}"
        ))),
    }
}

fn sql_op_to_graphql(op: &BinaryOperator) -> Result<&'static str, PgCompatError> {
    match op {
        BinaryOperator::Eq => Ok("_eq"),
        BinaryOperator::NotEq => Ok("_ne"),
        BinaryOperator::Gt => Ok("_gt"),
        BinaryOperator::GtEq => Ok("_ge"),
        BinaryOperator::Lt => Ok("_lt"),
        BinaryOperator::LtEq => Ok("_le"),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported SQL operator: {}",
            op
        ))),
    }
}

pub(crate) fn expr_to_field_name(expr: &Expr) -> Result<String, PgCompatError> {
    match expr {
        Expr::Identifier(ident) => Ok(ident.value.clone()),
        Expr::CompoundIdentifier(parts) => parts
            .last()
            .map(|p| p.value.clone())
            .ok_or_else(|| PgCompatError::UnsupportedSql("empty compound identifier".into())),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "expected column name, got: {}",
            expr
        ))),
    }
}

pub(crate) fn expr_to_graphql_value(expr: &Expr) -> Result<String, PgCompatError> {
    match expr {
        Expr::Value(vws) => value_to_graphql(&vws.value),
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Minus,
            expr,
        } => {
            let val = expr_to_graphql_value(expr)?;
            Ok(format!("-{}", val))
        }
        Expr::Cast { expr, .. } => expr_to_graphql_value(expr),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported value expression: {}",
            expr
        ))),
    }
}

pub(super) fn graphql_string(text: &str) -> String {
    serde_json::to_string(text).expect("a string always serializes")
}

pub(crate) fn value_to_graphql(value: &Value) -> Result<String, PgCompatError> {
    match value {
        Value::Number(n, _) => Ok(n.clone()),
        Value::SingleQuotedString(s) | Value::DoubleQuotedString(s) => Ok(graphql_string(s)),
        Value::Boolean(b) => Ok(b.to_string()),
        Value::Null => Ok("null".to_string()),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported value: {}",
            value
        ))),
    }
}

/// Convert a SQL expression to a GraphQL value with optional schema type hint.
///
/// When `type_hint` indicates a String field, numeric values are quoted as
/// GraphQL strings. This handles the extended query protocol case where
/// postgres.js sends all params as text and `substitute_params` treats
/// numeric-looking values as bare numbers.
pub(crate) fn typed_graphql_value(
    expr: &Expr,
    type_hint: Option<&ScalarKind>,
) -> Result<String, PgCompatError> {
    match expr {
        Expr::Value(vws) => typed_value_to_graphql(&vws.value, type_hint),
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Minus,
            expr,
        } => {
            let val = typed_graphql_value(expr, type_hint)?;
            Ok(format!("-{}", val))
        }
        Expr::Cast { expr, .. } => typed_graphql_value(expr, type_hint),
        _ => expr_to_graphql_value(expr),
    }
}

fn typed_value_to_graphql(
    value: &Value,
    type_hint: Option<&ScalarKind>,
) -> Result<String, PgCompatError> {
    let is_string_field = type_hint.is_some_and(|kind| {
        matches!(
            kind.base_kind(),
            ScalarKind::NillableString
                | ScalarKind::DocID
                | ScalarKind::None
                | ScalarKind::NillableDateTime
        )
    });

    match value {
        Value::Number(n, _) if is_string_field => Ok(format!("\"{}\"", n)),
        _ => value_to_graphql(value),
    }
}

pub(crate) fn translate_order(exprs: &[OrderByExpr]) -> Result<String, PgCompatError> {
    let mut parts = Vec::new();
    for expr in exprs {
        let field = expr_to_field_name(&expr.expr)?;
        let dir = if expr.options.asc == Some(false) {
            "DESC"
        } else {
            "ASC"
        };
        parts.push(format!("{{{}: {}}}", field, dir));
    }
    if parts.len() == 1 {
        Ok(parts.into_iter().next().unwrap())
    } else {
        Ok(format!("[{}]", parts.join(", ")))
    }
}

pub(crate) fn translate_limit_expr(expr: &Expr) -> Result<String, PgCompatError> {
    match expr {
        Expr::Value(vws) => match &vws.value {
            Value::Number(n, _) => Ok(n.clone()),
            _ => Err(PgCompatError::UnsupportedSql(format!(
                "unsupported LIMIT/OFFSET value: {}",
                vws.value
            ))),
        },
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported LIMIT/OFFSET expression: {}",
            expr
        ))),
    }
}

pub(crate) fn translate_projection(items: &[SelectItem]) -> Result<String, PgCompatError> {
    let mut fields = Vec::new();
    for item in items {
        match item {
            SelectItem::UnnamedExpr(expr) => {
                let name = projection_expr_to_field(expr)?;
                fields.push(name);
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                let _name = projection_expr_to_field(expr)?;
                fields.push(alias.value.clone());
            }
            SelectItem::Wildcard(_) => {
                fields.push("*".to_string());
            }
            _ => {
                return Err(PgCompatError::UnsupportedSql(format!(
                    "unsupported SELECT item: {}",
                    item
                )));
            }
        }
    }
    Ok(fields.join(" "))
}

fn projection_expr_to_field(expr: &Expr) -> Result<String, PgCompatError> {
    match expr {
        Expr::Identifier(ident) => Ok(ident.value.clone()),
        Expr::CompoundIdentifier(parts) => parts
            .last()
            .map(|p| p.value.clone())
            .ok_or_else(|| PgCompatError::UnsupportedSql("empty compound identifier".into())),
        Expr::Cast { expr, .. } => projection_expr_to_field(expr),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported SELECT expression: {}",
            expr
        ))),
    }
}

pub(crate) fn translate_synthetic_query(
    items: &[SelectItem],
) -> Result<SqlStatement, PgCompatError> {
    let mut columns = Vec::new();
    for item in items {
        match item {
            SelectItem::ExprWithAlias { expr, alias } => {
                let value = eval_const_expr(expr)?;
                columns.push((alias.value.clone(), value));
            }
            SelectItem::UnnamedExpr(expr) => {
                let value = eval_const_expr(expr)?;
                let name = format!("{}", expr);
                columns.push((name, value));
            }
            _ => {
                return Err(PgCompatError::UnsupportedSql(
                    "unsupported synthetic SELECT item".into(),
                ))
            }
        }
    }
    Ok(SqlStatement::SyntheticQuery { columns })
}

fn eval_const_expr(expr: &Expr) -> Result<String, PgCompatError> {
    match expr {
        Expr::Value(vws) => match &vws.value {
            Value::SingleQuotedString(s) | Value::DoubleQuotedString(s) => Ok(s.clone()),
            Value::Number(n, _) => Ok(n.clone()),
            Value::Boolean(b) => Ok(b.to_string()),
            Value::Null => Ok("".to_string()),
            _ => Err(PgCompatError::UnsupportedSql(format!(
                "unsupported constant: {}",
                vws.value
            ))),
        },
        Expr::Cast { expr, .. } => eval_const_expr(expr),
        Expr::Identifier(ident) => Ok(ident.value.clone()),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported synthetic expression: {}",
            expr
        ))),
    }
}

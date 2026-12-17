use schema::ScalarKind;
use serde_json::Value as JsonValue;
use sqlparser::ast::{BinaryOperator, Expr, OrderByExpr, SelectItem, Value};

use crate::error::PgCompatError;

use super::FieldTypeMap;

use super::SqlStatement;

pub(super) fn peel_nested(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}

pub(crate) fn translate_where(
    expr: &Expr,
    types: Option<&FieldTypeMap>,
) -> Result<String, PgCompatError> {
    predicate(expr, types, false)
}

pub(super) fn bind_where(
    expr: &Expr,
    types: Option<&FieldTypeMap>,
) -> Result<JsonValue, PgCompatError> {
    predicate(expr, types, false)
}

// SELECT/UPDATE inline their filter, DELETE shares bound variables with
// cascade discovery. Keep SQL typing and three-valued logic identical.
trait WhereFilter: Sized {
    fn literal(text: String) -> Result<Self, PgCompatError>;
    fn null() -> Self;
    fn is_null(&self) -> bool;
    fn list(values: Vec<Self>) -> Self;
    fn compare(field: &str, op: &str, value: Self) -> Self;
    fn combine(op: &str, left: Self, right: Self) -> Self;
}

impl WhereFilter for String {
    fn literal(text: String) -> Result<Self, PgCompatError> {
        Ok(text)
    }
    fn null() -> Self {
        "null".into()
    }
    fn is_null(&self) -> bool {
        self == "null"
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
}

impl WhereFilter for JsonValue {
    fn literal(text: String) -> Result<Self, PgCompatError> {
        // Never let serde_json round an out-of-range integer to a float.
        if matches!(text.as_bytes().first(), Some(b'-' | b'0'..=b'9'))
            && !text.contains(['.', 'E', 'e'])
        {
            return if text.starts_with('-') {
                text.parse::<i64>().map(Self::from)
            } else {
                text.parse::<u64>().map(Self::from)
            }
            .map_err(|_| {
                PgCompatError::UnsupportedSql("DELETE filter integer out of range".into())
            });
        }
        serde_json::from_str(&text)
            .map_err(|_| PgCompatError::UnsupportedSql(format!("invalid literal: {text}")))
    }
    fn null() -> Self {
        Self::Null
    }
    fn is_null(&self) -> bool {
        self.is_null()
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
}

fn member(name: &str, value: JsonValue) -> JsonValue {
    JsonValue::Object([(name.to_owned(), value)].into_iter().collect())
}

// Push NOT to the leaves: negating the two-valued GraphQL result would
// turn SQL UNKNOWN into TRUE, including the null guard on inequality.
fn predicate<F: WhereFilter>(
    expr: &Expr,
    types: Option<&FieldTypeMap>,
    invert: bool,
) -> Result<F, PgCompatError> {
    let expr = peel_nested(expr);
    match expr {
        Expr::BinaryOp { left, op, right } => translate_binary_op(left, op, right, types, invert),
        Expr::IsNull(inner) | Expr::IsNotNull(inner) => {
            let field = expr_to_field_name(inner)?;
            let op = if matches!(expr, Expr::IsNull(_)) ^ invert {
                "_eq"
            } else {
                "_ne"
            };
            Ok(F::compare(&field, op, F::null()))
        }
        Expr::InList {
            expr: inner,
            list,
            negated,
        } => {
            let field = expr_to_field_name(inner)?;
            let hint = types.and_then(|types| types.get(&field));
            let negated = *negated ^ invert;
            // NULL cannot establish a match and prevents every definite non-match.
            let mut has_null = false;
            let mut values = Vec::with_capacity(list.len());
            for item in list {
                let value = F::literal(typed_graphql_value(item, hint)?)?;
                if value.is_null() {
                    has_null = true;
                } else {
                    values.push(value);
                }
            }
            if values.is_empty() || (negated && has_null) {
                return Ok(no_match(&field));
            }
            let op = if negated { "_nin" } else { "_in" };
            Ok(comparison(&field, op, F::list(values)))
        }
        Expr::Like {
            expr: inner,
            pattern,
            negated,
            escape_char,
            ..
        }
        | Expr::ILike {
            expr: inner,
            pattern,
            negated,
            escape_char,
            ..
        } => {
            let field = expr_to_field_name(inner)?;
            // Defra's matcher implements only %, with no SQL escape syntax.
            // Inspect SQL literals before GraphQL adds escapes for quotes.
            let mut operand = pattern.as_ref();
            while let Expr::Cast { expr, .. } | Expr::UnaryOp { expr, .. } | Expr::Nested(expr) =
                operand
            {
                operand = expr;
            }
            let text = match operand {
                Expr::Value(v) => match &v.value {
                    Value::SingleQuotedString(s)
                    | Value::DoubleQuotedString(s)
                    | Value::Number(s, _) => s.as_str(),
                    Value::Null | Value::Boolean(_) => "",
                    other => {
                        return Err(PgCompatError::UnsupportedSql(format!(
                            "unsupported value: {other}"
                        )))
                    }
                },
                _ => "",
            };
            if escape_char.is_some() || text.contains('\\') {
                return Err(PgCompatError::UnsupportedSql(
                    "ESCAPE on LIKE or ILIKE".into(),
                ));
            }
            if text.contains('_') {
                return Err(PgCompatError::UnsupportedSql(
                    "single-character wildcard on LIKE or ILIKE".into(),
                ));
            }
            let pat = typed_graphql_value(pattern, Some(&ScalarKind::String))?;
            let op = match (matches!(expr, Expr::ILike { .. }), *negated ^ invert) {
                (false, false) => "_like",
                (false, true) => "_nlike",
                (true, false) => "_ilike",
                (true, true) => "_nilike",
            };
            Ok(comparison(&field, op, F::literal(pat)?))
        }
        Expr::Between {
            expr: inner,
            negated,
            low,
            high,
        } => {
            let field = expr_to_field_name(inner)?;
            let hint = types.and_then(|types| types.get(&field));
            // Either comparison alone can prove NOT BETWEEN, even with a NULL bound.
            let (join, lower, upper) = if *negated ^ invert {
                ("_or", "_lt", "_gt")
            } else {
                ("_and", "_ge", "_le")
            };
            let l = comparison(&field, lower, F::literal(typed_graphql_value(low, hint)?)?);
            let r = comparison(&field, upper, F::literal(typed_graphql_value(high, hint)?)?);
            Ok(F::combine(join, l, r))
        }
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Not,
            expr: inner,
        } => predicate(inner, types, !invert),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported WHERE expression: {}",
            expr
        ))),
    }
}

fn translate_binary_op<F: WhereFilter>(
    left: &Expr,
    op: &BinaryOperator,
    right: &Expr,
    types: Option<&FieldTypeMap>,
    invert: bool,
) -> Result<F, PgCompatError> {
    match op {
        BinaryOperator::And | BinaryOperator::Or => {
            let l = predicate(left, types, invert)?;
            let r = predicate(right, types, invert)?;
            let join = if matches!(op, BinaryOperator::And) ^ invert {
                "_and"
            } else {
                "_or"
            };
            Ok(F::combine(join, l, r))
        }
        _ => {
            let field = expr_to_field_name(left)?;
            let gql_op = sql_op_to_graphql(op, invert)?;
            // The column's declared type decides how its value is written, so
            // a Boolean filter stays a Boolean.
            let hint = types.and_then(|types| types.get(&field));
            let value = typed_graphql_value(right, hint)?;
            Ok(comparison(&field, gql_op, F::literal(value)?))
        }
    }
}

fn no_match<F: WhereFilter>(field: &str) -> F {
    F::combine(
        "_and",
        F::compare(field, "_eq", F::null()),
        F::compare(field, "_ne", F::null()),
    )
}

fn comparison<F: WhereFilter>(field: &str, op: &str, value: F) -> F {
    // After pushing down NOT, only SQL TRUE should pass. GraphQL's negative
    // operators also accept null fields, so require a non-null left operand.
    if value.is_null() {
        no_match(field)
    } else if matches!(op, "_ne" | "_nin" | "_nlike" | "_nilike") {
        F::combine(
            "_and",
            F::compare(field, "_ne", F::null()),
            F::compare(field, op, value),
        )
    } else {
        F::compare(field, op, value)
    }
}

fn sql_op_to_graphql(op: &BinaryOperator, invert: bool) -> Result<&'static str, PgCompatError> {
    match (op, invert) {
        (BinaryOperator::Eq, false) | (BinaryOperator::NotEq, true) => Ok("_eq"),
        (BinaryOperator::NotEq, false) | (BinaryOperator::Eq, true) => Ok("_ne"),
        (BinaryOperator::Gt, false) | (BinaryOperator::LtEq, true) => Ok("_gt"),
        (BinaryOperator::GtEq, false) | (BinaryOperator::Lt, true) => Ok("_ge"),
        (BinaryOperator::Lt, false) | (BinaryOperator::GtEq, true) => Ok("_lt"),
        (BinaryOperator::LtEq, false) | (BinaryOperator::Gt, true) => Ok("_le"),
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

fn negate_literal(expr: &Expr, hint: Option<&ScalarKind>) -> Result<String, PgCompatError> {
    use sqlparser::ast::UnaryOperator::{Minus, Plus};

    // Fold signs before quoting text or checking integer bounds. Parsing
    // the magnitude first would reject i64::MIN or round a wide integer.
    let mut negative = true;
    let mut operand = expr;
    loop {
        match operand {
            Expr::Nested(inner) | Expr::Cast { expr: inner, .. } => operand = inner,
            Expr::UnaryOp {
                op: op @ (Minus | Plus),
                expr: inner,
            } => {
                negative ^= *op == Minus;
                operand = inner;
            }
            _ => break,
        }
    }
    let Expr::Value(v) = operand else {
        return Err(PgCompatError::UnsupportedSql(format!(
            "expected number: {operand}"
        )));
    };
    match &v.value {
        Value::Null => Ok("null".into()),
        Value::Number(n, _) if negative => {
            if matches!(
                hint.map(|kind| kind.base_kind()),
                Some(
                    ScalarKind::NillableString
                        | ScalarKind::DocID
                        | ScalarKind::None
                        | ScalarKind::NillableDateTime
                )
            ) {
                Ok(format!("\"-{n}\""))
            } else {
                Ok(format!("-{n}"))
            }
        }
        Value::Number(..) => typed_value_to_graphql(&v.value, hint),
        Value::SingleQuotedString(_) | Value::DoubleQuotedString(_)
            if matches!(
                hint.map(|kind| kind.base_kind()),
                Some(
                    ScalarKind::NillableInt
                        | ScalarKind::NillableFloat32
                        | ScalarKind::NillableFloat64
                )
            ) =>
        {
            let mut number = typed_value_to_graphql(&v.value, hint)?;
            if negative {
                if number.starts_with('-') {
                    number.remove(0);
                } else {
                    number.insert(0, '-');
                }
            }
            Ok(number)
        }
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "expected number: {operand}"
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
            op: sqlparser::ast::UnaryOperator::Plus,
            expr,
        } if matches!(peel_nested(expr), Expr::Value(v) if matches!(v.value, Value::Number(..) | Value::Null))
            || matches!(
                type_hint.map(|k| k.base_kind()),
                Some(
                    ScalarKind::NillableInt
                        | ScalarKind::NillableFloat32
                        | ScalarKind::NillableFloat64
                )
            ) =>
        {
            typed_graphql_value(peel_nested(expr), type_hint)
        }
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Minus,
            expr,
        } => negate_literal(expr, type_hint),
        Expr::Cast { expr, .. } => typed_graphql_value(expr, type_hint),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported value expression: {expr}"
        ))),
    }
}

fn typed_value_to_graphql(
    value: &Value,
    type_hint: Option<&ScalarKind>,
) -> Result<String, PgCompatError> {
    let kind = type_hint.map(|kind| kind.base_kind());
    match value {
        Value::Number(n, _)
            if matches!(
                kind,
                Some(
                    ScalarKind::NillableString
                        | ScalarKind::DocID
                        | ScalarKind::None
                        | ScalarKind::NillableDateTime
                )
            ) =>
        {
            Ok(format!("\"{}\"", n))
        }
        Value::SingleQuotedString(text) | Value::DoubleQuotedString(text) => match kind {
            // A leading `+` is part of a phone number but not a GraphQL
            // numeric literal. Parse before emitting any unquoted text.
            Some(ScalarKind::NillableInt) => text
                .parse::<i64>()
                .map(|number| number.to_string())
                .map_err(|_| PgCompatError::UnsupportedSql(format!("invalid integer: {text}"))),
            Some(ScalarKind::NillableFloat32 | ScalarKind::NillableFloat64) => text
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(|number| number.to_string())
                .ok_or_else(|| PgCompatError::UnsupportedSql(format!("invalid float: {text}"))),
            Some(ScalarKind::NillableBool) if text.eq_ignore_ascii_case("true") => {
                Ok("true".to_string())
            }
            Some(ScalarKind::NillableBool) if text.eq_ignore_ascii_case("false") => {
                Ok("false".to_string())
            }
            _ => value_to_graphql(value),
        },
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
    super::catalog::bind::window_value(expr)
        .map(|value| value.to_string())
        .ok_or_else(|| {
            PgCompatError::UnsupportedSql(format!("unsupported LIMIT/OFFSET expression: {expr}"))
        })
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

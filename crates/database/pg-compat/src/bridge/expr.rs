use std::borrow::Cow;
use std::io::{self, Write};

use pgwire::api::Type;
use schema::ScalarKind;
use serde_json::Value as JsonValue;
use sqlparser::ast::{
    BinaryOperator, CastKind, DataType, Expr, OrderByExpr, SelectItem, TimezoneInfo, Value,
};

use crate::error::PgCompatError;

use super::FieldTypeMap;

use super::SqlStatement;

pub(crate) fn peel_nested(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}

pub(crate) fn translate_where(
    expr: &Expr,
    types: Option<&FieldTypeMap>,
) -> Result<String, PgCompatError> {
    Ok(bind_filter(expr, types)?.render())
}

pub(crate) fn bind_filter<'a>(
    expr: &'a Expr,
    types: Option<&FieldTypeMap>,
) -> Result<Filter<'a>, PgCompatError> {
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
trait WhereFilter<'a>: Sized {
    fn literal(expr: &'a Expr, hint: Option<&ScalarKind>) -> Result<Self, PgCompatError>;
    fn null() -> Self;
    fn is_null(&self) -> bool;
    fn list(values: Vec<Self>) -> Self;
    fn compare(field: &'a str, op: &'static str, value: Self) -> Self;
    fn combine(op: &'static str, left: Self, right: Self) -> Self;
}

/// Bind types once, but borrow the SQL text until the input is fetched.
/// In particular, neither Describe nor binding another input escapes strings.
pub(crate) enum Filter<'a> {
    Raw(Cow<'a, str>),
    Text(&'a str),
    Numeric {
        digits: &'a str,
        sign: &'static str,
        quoted: bool,
    },
    Number(serde_json::Number),
    List(Vec<Self>),
    Compare(&'a str, &'static str, Box<Self>),
    Combine(&'static str, Box<[Self; 2]>),
}

impl Filter<'_> {
    pub(crate) fn write(&self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Raw(text) => out.write_all(text.as_bytes()),
            Self::Text(text) => Ok(serde_json::to_writer(out, text)?),
            Self::Numeric {
                digits,
                sign,
                quoted,
            } => {
                let quote = if *quoted { "\"" } else { "" };
                write!(out, "{quote}{sign}{digits}{quote}")
            }
            Self::Number(number) => write!(out, "{number}"),
            Self::List(values) => {
                out.write_all(b"[")?;
                for (index, value) in values.iter().enumerate() {
                    if index != 0 {
                        out.write_all(b", ")?;
                    }
                    value.write(out)?;
                }
                out.write_all(b"]")
            }
            Self::Compare(field, op, value) => {
                write!(out, "{field}: {{{op}: ")?;
                value.write(out)?;
                out.write_all(b"}")
            }
            Self::Combine(op, pair) => {
                write!(out, "{op}: [{{")?;
                pair[0].write(out)?;
                out.write_all(b"}, {")?;
                pair[1].write(out)?;
                out.write_all(b"}]")
            }
        }
    }

    pub(crate) fn render(&self) -> String {
        let mut bytes = Vec::new();
        self.write(&mut bytes)
            .expect("writing to a Vec cannot fail");
        String::from_utf8(bytes).expect("GraphQL is UTF-8")
    }
}

impl<'a> WhereFilter<'a> for Filter<'a> {
    fn literal(expr: &'a Expr, hint: Option<&ScalarKind>) -> Result<Self, PgCompatError> {
        let filter = typed_literal(expr, hint)?;
        // Check the final sign: the magnitude of i64::MIN only fits when negative.
        // DELETE instead binds JSON and can represent positive u64 values.
        if matches!(
            hint.map(|kind| kind.base_kind()),
            Some(ScalarKind::NillableInt)
        ) {
            if let Filter::Numeric {
                digits,
                sign,
                quoted: false,
            } = &filter
            {
                let text = if sign.is_empty() {
                    Cow::Borrowed(*digits)
                } else {
                    Cow::Owned(format!("{sign}{digits}"))
                };
                if is_integer_token(&text) && text.parse::<i64>().is_err() {
                    return Err(PgCompatError::UnsupportedSql(format!(
                        "invalid integer: {text}"
                    )));
                }
            }
        }
        Ok(filter)
    }
    fn null() -> Self {
        Self::Raw("null".into())
    }
    fn is_null(&self) -> bool {
        matches!(self, Self::Raw(text) if text == "null")
    }
    fn list(values: Vec<Self>) -> Self {
        Self::List(values)
    }
    fn compare(field: &'a str, op: &'static str, value: Self) -> Self {
        Self::Compare(field, op, Box::new(value))
    }
    fn combine(op: &'static str, left: Self, right: Self) -> Self {
        Self::Combine(op, Box::new([left, right]))
    }
}

fn is_integer_token(text: &str) -> bool {
    matches!(text.as_bytes().first(), Some(b'-' | b'0'..=b'9')) && !text.contains(['.', 'E', 'e'])
}

impl WhereFilter<'_> for JsonValue {
    fn literal(expr: &Expr, hint: Option<&ScalarKind>) -> Result<Self, PgCompatError> {
        let text = typed_graphql_value(expr, hint)?;
        // Never let serde_json round an out-of-range integer to a float.
        if is_integer_token(&text) {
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
fn predicate<'a, F>(
    expr: &'a Expr,
    types: Option<&FieldTypeMap>,
    invert: bool,
) -> Result<F, PgCompatError>
where
    F: WhereFilter<'a>,
{
    let expr = peel_nested(expr);
    match expr {
        Expr::BinaryOp { left, op, right } => translate_binary_op(left, op, right, types, invert),
        Expr::IsNull(inner) | Expr::IsNotNull(inner) => {
            let field = field_name(inner)?;
            let op = if matches!(expr, Expr::IsNull(_)) ^ invert {
                "_eq"
            } else {
                "_ne"
            };
            Ok(F::compare(field, op, F::null()))
        }
        Expr::InList {
            expr: inner,
            list,
            negated,
        } => {
            let field = field_name(inner)?;
            let hint = types.and_then(|types| types.get(field));
            let negated = *negated ^ invert;
            // NULL cannot establish a match and prevents every definite non-match.
            let mut has_null = false;
            let mut values = Vec::with_capacity(list.len());
            for item in list {
                let value = F::literal(item, hint)?;
                if value.is_null() {
                    has_null = true;
                } else {
                    values.push(value);
                }
            }
            if values.is_empty() || (negated && has_null) {
                return Ok(no_match(field));
            }
            let op = if negated { "_nin" } else { "_in" };
            Ok(comparison(field, op, F::list(values)))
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
            let field = field_name(inner)?;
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
                        )));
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
            let pat = F::literal(pattern, Some(&ScalarKind::String))?;
            let op = match (matches!(expr, Expr::ILike { .. }), *negated ^ invert) {
                (false, false) => "_like",
                (false, true) => "_nlike",
                (true, false) => "_ilike",
                (true, true) => "_nilike",
            };
            Ok(comparison(field, op, pat))
        }
        Expr::Between {
            expr: inner,
            negated,
            low,
            high,
        } => {
            let field = field_name(inner)?;
            let hint = types.and_then(|types| types.get(field));
            // Either comparison alone can prove NOT BETWEEN, even with a NULL bound.
            let (join, lower, upper) = if *negated ^ invert {
                ("_or", "_lt", "_gt")
            } else {
                ("_and", "_ge", "_le")
            };
            let l = comparison(field, lower, F::literal(low, hint)?);
            let r = comparison(field, upper, F::literal(high, hint)?);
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

fn translate_binary_op<'a, F>(
    left: &'a Expr,
    op: &BinaryOperator,
    right: &'a Expr,
    types: Option<&FieldTypeMap>,
    invert: bool,
) -> Result<F, PgCompatError>
where
    F: WhereFilter<'a>,
{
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
            let field = field_name(left)?;
            let gql_op = sql_op_to_graphql(op, invert)?;
            // The column's declared type decides how its value is written, so
            // a Boolean filter stays a Boolean.
            let hint = types.and_then(|types| types.get(field));
            Ok(comparison(field, gql_op, F::literal(right, hint)?))
        }
    }
}

fn no_match<'a, F>(field: &'a str) -> F
where
    F: WhereFilter<'a>,
{
    F::combine(
        "_and",
        F::compare(field, "_eq", F::null()),
        F::compare(field, "_ne", F::null()),
    )
}

fn comparison<'a, F>(field: &'a str, op: &'static str, value: F) -> F
where
    F: WhereFilter<'a>,
{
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
    field_name(expr).map(str::to_owned)
}

fn field_name(expr: &Expr) -> Result<&str, PgCompatError> {
    match expr {
        Expr::Identifier(ident) => Ok(&ident.value),
        Expr::CompoundIdentifier(parts) => parts
            .last()
            .map(|p| p.value.as_str())
            .ok_or_else(|| PgCompatError::UnsupportedSql("empty compound identifier".into())),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "expected column name, got: {}",
            expr
        ))),
    }
}

pub(super) fn graphql_string(text: &str) -> String {
    serde_json::to_string(text).expect("a string always serializes")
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
    Ok(typed_literal(expr, type_hint)?.render())
}

fn typed_literal<'a>(
    expr: &'a Expr,
    type_hint: Option<&ScalarKind>,
) -> Result<Filter<'a>, PgCompatError> {
    let mut literal = expr;
    let mut minus_count = 0usize;
    let mut signed = false;
    let value = loop {
        match literal {
            Expr::Cast { expr, .. } | Expr::Nested(expr) => literal = expr,
            Expr::UnaryOp {
                op: sqlparser::ast::UnaryOperator::Plus,
                expr,
            } => {
                signed = true;
                literal = expr;
            }
            Expr::UnaryOp {
                op: sqlparser::ast::UnaryOperator::Minus,
                expr,
            } => {
                minus_count += 1;
                signed = true;
                literal = expr;
            }
            Expr::Value(value) => break &value.value,
            _ => {
                return Err(PgCompatError::UnsupportedSql(format!(
                    "unsupported value expression: {literal}"
                )));
            }
        }
    };
    let kind = type_hint.map(|kind| kind.base_kind());
    match value {
        Value::Number(number, _) => {
            let is_string_field = matches!(
                kind,
                Some(
                    ScalarKind::NillableString
                        | ScalarKind::DocID
                        | ScalarKind::None
                        | ScalarKind::NillableDateTime
                )
            );
            // PostgreSQL applies the sign to the numeric before a text column
            // casts it: `+42` stores `42`, while quoted `'+42'` keeps its sign.
            let sign = if !minus_count.is_multiple_of(2) {
                "-"
            } else {
                ""
            };
            Ok(Filter::Numeric {
                digits: number,
                sign,
                quoted: is_string_field,
            })
        }
        Value::SingleQuotedString(text) | Value::DoubleQuotedString(text) => {
            match kind {
                // A leading `+` is part of a phone number but not a GraphQL
                // numeric literal. Parse before emitting any unquoted text.
                Some(ScalarKind::NillableInt) => {
                    let number = text.parse::<i64>().map_err(|_| {
                        PgCompatError::UnsupportedSql(format!("invalid integer: {text}"))
                    })?;
                    let number = if minus_count.is_multiple_of(2) {
                        number
                    } else {
                        number.checked_neg().ok_or_else(|| {
                            PgCompatError::UnsupportedSql(format!(
                                "integer overflow negating {text}"
                            ))
                        })?
                    };
                    Ok(Filter::Number(number.into()))
                }
                Some(ScalarKind::NillableFloat32 | ScalarKind::NillableFloat64) => {
                    let mut number = text.parse::<f64>().map_err(|_| {
                        PgCompatError::UnsupportedSql(format!("invalid float: {text}"))
                    })?;
                    if !minus_count.is_multiple_of(2) {
                        number = -number;
                    }
                    serde_json::Number::from_f64(number)
                        .map(Filter::Number)
                        .ok_or_else(|| {
                            PgCompatError::UnsupportedSql(format!("invalid float: {text}"))
                        })
                }
                Some(ScalarKind::NillableBool) if signed => Err(PgCompatError::UnsupportedSql(
                    "unary sign requires a numeric literal".into(),
                )),
                Some(ScalarKind::NillableBool) if text.eq_ignore_ascii_case("true") => {
                    Ok(Filter::Raw("true".into()))
                }
                Some(ScalarKind::NillableBool) if text.eq_ignore_ascii_case("false") => {
                    Ok(Filter::Raw("false".into()))
                }
                _ if signed => Err(PgCompatError::UnsupportedSql(
                    "unary sign requires a numeric literal".into(),
                )),
                _ => Ok(Filter::Text(text)),
            }
        }
        _ if signed => Err(PgCompatError::UnsupportedSql(
            "unary sign requires a numeric literal".into(),
        )),
        Value::Boolean(b) => Ok(Filter::Raw(if *b { "true" } else { "false" }.into())),
        Value::Null => Ok(Filter::null()),
        _ => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported value: {value}"
        ))),
    }
}

pub(crate) fn translate_order(
    exprs: &[OrderByExpr],
    columns: &[SelectColumn],
) -> Result<String, PgCompatError> {
    let mut parts = Vec::new();
    for expr in exprs {
        let mut field = field_name(&expr.expr)?;
        if let Expr::Identifier(id) = &expr.expr {
            let alias = super::join::alias_name(id);
            let mut matches = columns.iter().filter(|column| match &column.alias {
                Some(label) => *label == alias,
                None => column.source == id.value,
            });
            if let Some(column) = matches.next() {
                field = &column.source;
                if matches.any(|other| other.source != field || other.casts != column.casts) {
                    return Err(PgCompatError::UnsupportedSql(format!(
                        "ambiguous ORDER BY column: {id}"
                    )));
                }
            }
        }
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

#[derive(Debug, PartialEq)]
pub struct SelectColumn {
    pub source: String,
    pub alias: Option<String>,
    pub casts: Vec<Type>,
}

pub(crate) fn translate_projection(items: &[SelectItem]) -> crate::Result<Vec<SelectColumn>> {
    items
        .iter()
        .map(|item| {
            let (expr, alias) = match item {
                SelectItem::UnnamedExpr(expr) => (expr, None),
                SelectItem::ExprWithAlias { expr, alias } => {
                    (expr, Some(super::join::alias_name(alias).into_owned()))
                }
                SelectItem::Wildcard(_) => {
                    return Ok(SelectColumn {
                        source: "*".to_string(),
                        alias: None,
                        casts: Vec::new(),
                    })
                }
                _ => {
                    return Err(PgCompatError::UnsupportedSql(format!(
                        "unsupported SELECT item: {item}"
                    )))
                }
            };
            let mut casts = Vec::new();
            let source = projection_expr_to_field(expr, &mut casts)?;
            Ok(SelectColumn {
                source,
                alias,
                casts,
            })
        })
        .collect()
}

// GraphQL needs each source only once. SQL still has one slot per select item.
pub(super) fn projection_fields(columns: &[SelectColumn]) -> String {
    use rapidhash::{HashSetExt, RapidHashSet};
    let mut seen = RapidHashSet::new();
    let mut fields = String::new();
    for column in columns {
        if columns.len() > 1 && !seen.insert(&column.source) {
            continue;
        }
        if !fields.is_empty() {
            fields.push(' ');
        }
        fields.push_str(&column.source);
    }
    fields
}

fn projection_expr_to_field(
    mut expr: &Expr,
    casts: &mut Vec<Type>,
) -> Result<String, PgCompatError> {
    while let Expr::Cast {
        kind: CastKind::Cast | CastKind::DoubleColon,
        expr: inner,
        data_type,
        format: None,
    } = peel_nested(expr)
    {
        let target = match data_type {
            DataType::SmallInt(None) | DataType::Int2(None) => Type::INT2,
            DataType::Integer(None) | DataType::Int(None) | DataType::Int4(None) => Type::INT4,
            DataType::BigInt(None) | DataType::Int8(None) => Type::INT8,
            DataType::Real | DataType::Float4 | DataType::Float(Some(1..=24)) => Type::FLOAT4,
            DataType::DoublePrecision
            | DataType::Float8
            | DataType::Float(None | Some(25..=53)) => Type::FLOAT8,
            DataType::Text => Type::TEXT,
            DataType::Boolean | DataType::Bool => Type::BOOL,
            DataType::Bytea => Type::BYTEA,
            DataType::JSONB => Type::JSONB,
            DataType::Timestamp(None, TimezoneInfo::Tz | TimezoneInfo::WithTimeZone) => {
                Type::TIMESTAMPTZ
            }
            _ => {
                return Err(PgCompatError::UnsupportedSql(
                    "unsupported projected column cast".into(),
                ))
            }
        };
        casts.push(target);
        expr = inner;
    }
    casts.reverse();
    match peel_nested(expr) {
        Expr::Identifier(ident) => Ok(ident.value.clone()),
        Expr::CompoundIdentifier(parts) => parts
            .last()
            .map(|p| p.value.clone())
            .ok_or_else(|| PgCompatError::UnsupportedSql("empty compound identifier".into())),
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
                ));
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

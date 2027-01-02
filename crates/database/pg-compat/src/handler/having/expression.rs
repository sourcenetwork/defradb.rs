use std::cmp::Ordering;

use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use serde_json::Value;
use sqlparser::ast::{BinaryOperator, UnaryOperator};

use super::super::pg_error;
use super::decimal::Decimal;
use super::value::{arithmetic, cast_integer, compare, integer, is_float, truth};

#[derive(Clone, PartialEq)]
pub(super) enum Expression {
    Literal(Value),
    Timestamp(String),
    Decimal(Decimal),
    Column(usize, Type),
    Key(usize, Type),
    Aggregate(usize, Type),
    Binary(Box<Self>, BinaryOperator, Box<Self>),
    Unary(UnaryOperator, Box<Self>),
    IsNull(Box<Self>, bool),
    Pattern {
        escape: Option<String>,
        value: Box<Self>,
        pattern: Box<Self>,
        negated: bool,
        case_insensitive: bool,
    },
    Between {
        value: Box<Self>,
        low: Box<Self>,
        high: Box<Self>,
        negated: bool,
    },
    InList {
        value: Box<Self>,
        list: Vec<Self>,
        negated: bool,
    },
    Scalar(String, Vec<Self>),
    Coalesce(Vec<Self>, Type),
    Cast(Box<Self>, Type, Option<usize>),
    Case(
        Option<Box<Self>>,
        Vec<(Self, Self)>,
        Option<Box<Self>>,
        Type,
    ),
}

impl Expression {
    pub fn columns(&self, slots: &mut rapidhash::RapidHashSet<usize>) {
        match self {
            Self::Column(index, _) => {
                slots.insert(*index);
            }
            Self::Binary(left, _, right) => {
                left.columns(slots);
                right.columns(slots);
            }
            Self::Unary(_, inner) | Self::IsNull(inner, _) | Self::Cast(inner, _, _) => {
                inner.columns(slots)
            }
            Self::Pattern { value, pattern, .. } => {
                value.columns(slots);
                pattern.columns(slots);
            }
            Self::Between {
                value, low, high, ..
            } => {
                value.columns(slots);
                low.columns(slots);
                high.columns(slots);
            }
            Self::InList { value, list, .. } => {
                value.columns(slots);
                for item in list {
                    item.columns(slots);
                }
            }
            Self::Scalar(_, args) | Self::Coalesce(args, _) => {
                for argument in args {
                    argument.columns(slots);
                }
            }
            Self::Case(operand, cases, otherwise, _) => {
                if let Some(operand) = operand {
                    operand.columns(slots);
                }
                for (condition, result) in cases {
                    condition.columns(slots);
                    result.columns(slots);
                }
                if let Some(otherwise) = otherwise {
                    otherwise.columns(slots);
                }
            }
            _ => {}
        }
    }

    pub fn datatype(&self) -> Type {
        use BinaryOperator::*;
        match self {
            Self::Column(_, kind) | Self::Key(_, kind) | Self::Aggregate(_, kind) => kind.clone(),
            Self::Cast(_, Type::INT2 | Type::INT4, _) => Type::INT8,
            Self::Cast(_, kind, _) => kind.clone(),
            Self::Decimal(_) => Type::FLOAT8,
            Self::Timestamp(_) => Type::TIMESTAMPTZ,
            Self::Literal(Value::Number(number)) if number.is_f64() => Type::FLOAT8,
            Self::Literal(Value::Number(_)) => Type::INT8,
            Self::Literal(Value::Bool(_))
            | Self::IsNull(..)
            | Self::Between { .. }
            | Self::InList { .. }
            | Self::Pattern { .. }
            | Self::Unary(UnaryOperator::Not, _) => Type::BOOL,
            Self::Binary(_, Eq | NotEq | Gt | GtEq | Lt | LtEq | And | Or, _) => Type::BOOL,
            Self::Binary(_, StringConcat, _) => Type::TEXT,
            Self::Binary(a, _, b) => match (a.datatype(), b.datatype()) {
                (Type::FLOAT4, Type::FLOAT4) => Type::FLOAT4,
                (a, b) if is_float(&a) || is_float(&b) => Type::FLOAT8,
                // An operand of no known type, such as NULL, does not decide.
                _ => Type::INT8,
            },
            Self::Unary(_, inner) => match inner.datatype() {
                kind if is_float(&kind) => kind,
                _ => Type::INT8,
            },
            Self::Scalar(name, args) if name == "abs" => {
                args.first().map(Self::datatype).unwrap_or(Type::TEXT)
            }
            Self::Coalesce(_, kind) | Self::Case(_, _, _, kind) => kind.clone(),
            _ => Type::TEXT,
        }
    }

    pub fn evaluate(
        &self,
        row: &[Value],
        keys: &[Value],
        aggregates: &[Value],
    ) -> PgWireResult<Value> {
        let evaluate = |expression: &Self| expression.evaluate(row, keys, aggregates);
        match self {
            Self::Literal(value) => Ok(value.clone()),
            Self::Timestamp(text) => Ok(text.clone().into()),
            Self::Decimal(decimal) => Ok(decimal.nearest.clone()),
            Self::Column(index, Type::TIMESTAMPTZ) if !row[*index].is_null() => {
                let text = row[*index].as_str().unwrap_or_default();
                Ok(super::value::instant(text)?.into())
            }
            Self::Column(index, kind) => Ok(typed(row[*index].clone(), kind)),
            Self::Key(index, _) => Ok(keys[*index].clone()),
            Self::Aggregate(index, _) => Ok(aggregates[*index].clone()),
            Self::Binary(left, op, right) => {
                use BinaryOperator::*;
                let a = evaluate(left)?;
                if matches!(op, And | Or) {
                    let left = truth(&a, "Boolean expression")?;
                    let decisive = *op == Or;
                    if left == Some(decisive) {
                        return Ok(decisive.into());
                    }
                    let right = truth(&evaluate(right)?, "Boolean expression")?;
                    return Ok(match (left, right) {
                        (_, Some(value)) if value == decisive => decisive.into(),
                        (Some(_), Some(_)) => (!decisive).into(),
                        _ => Value::Null,
                    });
                }
                let b = evaluate(right)?;
                if matches!(op, Eq | NotEq | Gt | GtEq | Lt | LtEq) {
                    let Some(order) = left.order(&a, right, &b)? else {
                        return Ok(Value::Null);
                    };
                    return Ok(match op {
                        Eq => order.is_eq(),
                        NotEq => !order.is_eq(),
                        Gt => order.is_gt(),
                        GtEq => !order.is_lt(),
                        Lt => order.is_lt(),
                        LtEq => !order.is_gt(),
                        _ => unreachable!(),
                    }
                    .into());
                }
                arithmetic(&a, op, &b)
            }
            Self::Unary(op, inner) => {
                let value = evaluate(inner)?;
                match op {
                    UnaryOperator::Not => Ok(truth(&value, "NOT")?
                        .map(|value| Value::Bool(!value))
                        .unwrap_or(Value::Null)),
                    UnaryOperator::Plus => Ok(value),
                    UnaryOperator::Minus => arithmetic(&0.into(), &BinaryOperator::Minus, &value),
                    _ => Err(pg_error(
                        "42601",
                        format!("unsupported unary operator: {op}"),
                    )),
                }
            }
            Self::IsNull(inner, negated) => Ok((evaluate(inner)?.is_null() != *negated).into()),
            Self::Pattern {
                escape,
                value,
                pattern,
                negated,
                case_insensitive,
            } => {
                let value = evaluate(value)?;
                let pattern = evaluate(pattern)?;
                // PostgreSQL evaluates like_escape(pattern, escape) before
                // the strict LIKE operator checks its left operand.
                if pattern.is_null() {
                    return Ok(Value::Null);
                }
                let escape = super::pattern::escape_char(escape.as_deref())?;
                if value.is_null() {
                    return Ok(Value::Null);
                }
                let pattern = pattern
                    .as_str()
                    .ok_or_else(|| pg_error("42804", "LIKE requires a string pattern".into()))?;
                let value = value
                    .as_str()
                    .ok_or_else(|| pg_error("42804", "LIKE requires a string value".into()))?;
                let matches = super::pattern::matches(value, pattern, escape, *case_insensitive)?;
                Ok((matches != *negated).into())
            }
            Self::Between {
                value,
                low,
                high,
                negated,
            } => {
                let operand = evaluate(value)?;
                let lower = value.order(&operand, low, &evaluate(low)?)?;
                let upper = value.order(&operand, high, &evaluate(high)?)?;
                if lower.is_some_and(Ordering::is_lt) || upper.is_some_and(Ordering::is_gt) {
                    Ok((*negated).into())
                } else if lower.is_none() || upper.is_none() {
                    Ok(Value::Null)
                } else {
                    Ok((!*negated).into())
                }
            }
            Self::InList {
                value,
                list,
                negated,
            } => {
                let operand = evaluate(value)?;
                let mut unknown = false;
                for item in list {
                    match value.order(&operand, item, &evaluate(item)?)? {
                        Some(Ordering::Equal) => return Ok((!*negated).into()),
                        None => unknown = true,
                        _ => {}
                    }
                }
                Ok(if unknown {
                    Value::Null
                } else {
                    (*negated).into()
                })
            }
            Self::Case(operand, cases, otherwise, kind) => {
                let operand = operand
                    .as_ref()
                    .map(|expression| Ok::<_, PgWireError>((expression, evaluate(expression)?)))
                    .transpose()?;
                for (condition, result) in cases {
                    let value = evaluate(condition)?;
                    let applies = match &operand {
                        Some((operand, compared)) => operand
                            .order(compared, condition, &value)?
                            .is_some_and(|order| order.is_eq()),
                        None => truth(&value, "CASE")? == Some(true),
                    };
                    if applies {
                        return Ok(typed(evaluate(result)?, kind));
                    }
                }
                otherwise
                    .as_ref()
                    .map(|expression| Ok(typed(evaluate(expression)?, kind)))
                    .unwrap_or(Ok(Value::Null))
            }
            Self::Coalesce(args, kind) => {
                for expression in args {
                    let value = evaluate(expression)?;
                    if !value.is_null() {
                        return Ok(typed(value, kind));
                    }
                }
                Ok(Value::Null)
            }
            Self::Scalar(name, args) => {
                let args = args
                    .iter()
                    .map(evaluate)
                    .collect::<PgWireResult<Vec<_>>>()?;
                match name.as_str() {
                    _ if args.first().is_some_and(Value::is_null) => Ok(Value::Null),
                    "lower" => Ok(args[0]
                        .as_str()
                        .ok_or_else(|| pg_error("42804", "LOWER requires text".into()))?
                        .to_lowercase()
                        .into()),
                    "upper" => Ok(args[0]
                        .as_str()
                        .ok_or_else(|| pg_error("42804", "UPPER requires text".into()))?
                        .to_uppercase()
                        .into()),
                    "abs" => {
                        if compare(&args[0], &0.into())?.is_some_and(|order| order.is_lt()) {
                            arithmetic(&0.into(), &BinaryOperator::Minus, &args[0])
                        } else {
                            Ok(args[0].clone())
                        }
                    }
                    _ => Err(pg_error(
                        "42601",
                        format!("unsupported scalar function: {name}"),
                    )),
                }
            }
            Self::Cast(inner, kind, limit) => {
                let value = evaluate(inner)?;
                if value.is_null() {
                    return Ok(value);
                }
                if *kind == Type::TEXT {
                    let mut text = match value {
                        Value::String(text) => text,
                        other => other.to_string(),
                    };
                    if let Some(n) = limit {
                        if let Some((end, _)) = text.char_indices().nth(*n) {
                            text.truncate(end);
                        }
                    }
                    return Ok(text.into());
                }
                if *kind != Type::FLOAT8 {
                    let literal = match inner.as_ref() {
                        Self::Decimal(decimal) => Some(decimal),
                        _ => None,
                    };
                    return cast_integer(&value, kind, literal);
                }
                let text = match &value {
                    Value::String(text) => text.trim().to_owned(),
                    Value::Number(number) => number.to_string(),
                    _ => {
                        return Err(pg_error(
                            "42846",
                            "cannot cast value to double precision".into(),
                        ))
                    }
                };
                if text.parse::<f64>().is_err() {
                    return Err(pg_error(
                        "22P02",
                        format!("invalid input syntax for type double precision: \"{text}\""),
                    ));
                }
                Ok(Decimal::parse(&text)?.nearest)
            }
        }
    }

    /// How two evaluated operands order. A literal an `i64` cannot hold
    /// compares with an integer by its exact position.
    fn order(&self, a: &Value, other: &Self, b: &Value) -> PgWireResult<Option<Ordering>> {
        match (self, integer(a), other, integer(b)) {
            (Self::Decimal(literal), _, _, Some(value)) => {
                Ok(Some(literal.order_of(value).reverse()))
            }
            (_, Some(value), Self::Decimal(literal), _) => Ok(Some(literal.order_of(value))),
            _ => compare(a, b),
        }
    }
}

/// A read answers a whole float as an integer, and a CASE may mix the two.
/// Arithmetic needs the value in the type its expression has.
fn typed(value: Value, kind: &Type) -> Value {
    match integer(&value) {
        Some(whole) if is_float(kind) => (whole as f64).into(),
        _ => value,
    }
}

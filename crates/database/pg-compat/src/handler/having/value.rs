use std::cmp::Ordering;

use pgwire::error::PgWireResult;
use serde_json::Value;
use sqlparser::ast::BinaryOperator;

use super::super::pg_error;

pub(super) fn key(value: Value) -> Value {
    if let Value::Number(number) = &value {
        if number.is_f64() {
            let float = number.as_f64().unwrap();
            if float.fract() == 0.0 {
                if (0.0..18446744073709551616.0).contains(&float) {
                    return (float as u64).into();
                }
                if (-9223372036854775808.0..0.0).contains(&float) {
                    return (float as i64).into();
                }
            }
        }
    }
    value
}

pub(super) fn number(text: &str) -> PgWireResult<Value> {
    if let Ok(value) = text.parse::<i64>() {
        return Ok(value.into());
    }
    if let Ok(value) = text.parse::<u64>() {
        return Ok(value.into());
    }
    text.parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map(Value::Number)
        .ok_or_else(|| pg_error("22003", format!("numeric value out of range: {text}")))
}

pub(super) fn integer(value: &Value) -> Option<i128> {
    value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
}

pub(super) fn compare(left: &Value, right: &Value) -> PgWireResult<Option<Ordering>> {
    if left.is_null() || right.is_null() {
        return Ok(None);
    }
    let ordering = match (left, right) {
        (Value::Number(_), Value::Number(_)) => match (integer(left), integer(right)) {
            (Some(a), Some(b)) => Some(a.cmp(&b)),
            (Some(a), None) => Some(integer_float(a, right.as_f64().unwrap())),
            (None, Some(b)) => Some(integer_float(b, left.as_f64().unwrap()).reverse()),
            _ => left.as_f64().unwrap().partial_cmp(&right.as_f64().unwrap()),
        },
        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
        (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
        _ => return Err(pg_error("42804", "values cannot be compared".into())),
    };
    Ok(ordering)
}

fn integer_float(integer: i128, float: f64) -> Ordering {
    if float >= i128::MAX as f64 {
        return Ordering::Less;
    }
    if float <= i128::MIN as f64 {
        return Ordering::Greater;
    }
    integer.cmp(&(float as i128)).then_with(|| {
        if float.fract() > 0.0 {
            Ordering::Less
        } else if float.fract() < 0.0 {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    })
}

pub(super) fn truth(value: &Value, context: &str) -> PgWireResult<Option<bool>> {
    match value {
        Value::Null => Ok(None),
        Value::Bool(value) => Ok(Some(*value)),
        _ => Err(pg_error(
            "42804",
            format!("argument of {context} must be type boolean"),
        )),
    }
}

pub(super) fn arithmetic(left: &Value, op: &BinaryOperator, right: &Value) -> PgWireResult<Value> {
    use BinaryOperator::*;
    if left.is_null() || right.is_null() {
        return Ok(Value::Null);
    }
    if *op == StringConcat {
        return Ok(format!(
            "{}{}",
            left.as_str().unwrap_or(&left.to_string()),
            right.as_str().unwrap_or(&right.to_string())
        )
        .into());
    }
    if let (Some(a), Some(b)) = (integer(left), integer(right)) {
        if matches!(op, Divide | Modulo) && b == 0 {
            return Err(pg_error("22012", "division by zero".into()));
        }
        let value = match op {
            Plus => a.checked_add(b),
            Minus => a.checked_sub(b),
            Multiply => a.checked_mul(b),
            Divide => a.checked_div(b),
            Modulo => a.checked_rem(b),
            _ => None,
        }
        .and_then(|value| i64::try_from(value).ok());
        return value
            .map(Value::from)
            .ok_or_else(|| pg_error("22003", "integer out of range".into()));
    }
    let (Some(a), Some(b)) = (left.as_f64(), right.as_f64()) else {
        return Err(pg_error(
            "42804",
            "arithmetic requires numeric operands".into(),
        ));
    };
    if matches!(op, Divide | Modulo) && b == 0.0 {
        return Err(pg_error("22012", "division by zero".into()));
    }
    let value = match op {
        Plus => a + b,
        Minus => a - b,
        Multiply => a * b,
        Divide => a / b,
        Modulo => a % b,
        _ => {
            return Err(pg_error(
                "42601",
                format!("unsupported arithmetic operator: {op}"),
            ))
        }
    };
    serde_json::Number::from_f64(value)
        .map(Value::Number)
        .ok_or_else(|| pg_error("22003", "numeric value out of range".into()))
}

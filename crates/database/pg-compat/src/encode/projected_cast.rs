//! Bind casts once, before the read. Integer targets can narrow or widen a
//! previously checked integer, but only the first conversion may round a float.

use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};
use serde_json::Value;

use crate::handler::pg_error;

#[derive(Clone, Copy)]
enum Source {
    Integer,
    Single,
    Double,
}

#[derive(Clone, Copy)]
pub(super) struct IntegerCast<'a> {
    source: Source,
    targets: &'a [Type],
}

pub(super) fn bind<'a>(
    source: &Type,
    targets: &'a [Type],
) -> PgWireResult<Option<IntegerCast<'a>>> {
    let Some(first) = targets.iter().position(|target| target != source) else {
        return Ok(None);
    };
    let targets = &targets[first..];
    let unsupported = || {
        pg_error(
            "42601",
            "unsupported SQL: unsupported projected column cast".into(),
        )
    };
    if !targets
        .iter()
        .all(|ty| matches!(*ty, Type::INT2 | Type::INT4 | Type::INT8))
    {
        return Err(unsupported());
    }
    let source = match *source {
        Type::INT8 => Source::Integer,
        Type::FLOAT4 => Source::Single,
        Type::FLOAT8 => Source::Double,
        _ => return Err(unsupported()),
    };
    Ok(Some(IntegerCast { source, targets }))
}

fn overflow(ty: &Type) -> PgWireError {
    let message = match *ty {
        Type::INT2 => "smallint out of range",
        Type::INT4 => "integer out of range",
        _ => "bigint out of range",
    };
    pg_error("22003", message.into())
}

pub(super) fn integer_value(value: &Value, cast: IntegerCast<'_>) -> PgWireResult<i64> {
    let invalid = || pg_error("XX000", "expected a numeric column value".into());
    let integer = match cast.source {
        Source::Integer => value.as_i64().ok_or_else(invalid)?,
        Source::Single | Source::Double => {
            let mut number = value.as_f64().ok_or_else(invalid)?;
            if matches!(cast.source, Source::Single) {
                number = f64::from(number as f32);
            }
            let rounded = number.round_ties_even();
            // i64::MAX rounds up to 2^63 as f64. Check the half-open interval
            // before `as`, which would otherwise saturate both endpoints.
            const LOWER: f64 = i64::MIN as f64;
            if !(LOWER..-LOWER).contains(&rounded) {
                return Err(overflow(&cast.targets[0]));
            }
            rounded as i64
        }
    };
    for target in cast.targets {
        match *target {
            Type::INT2 if i16::try_from(integer).is_err() => return Err(overflow(target)),
            Type::INT4 if i32::try_from(integer).is_err() => return Err(overflow(target)),
            _ => {}
        }
    }
    Ok(integer)
}

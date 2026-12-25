//! Numeric literals an `i64` cannot hold.

use std::cmp::Ordering;

use pgwire::error::PgWireResult;
use serde_json::{Number, Value};

use super::super::pg_error;

/// A decimal, exponent or oversized literal. Arithmetic uses its nearest
/// double; a comparison with an integer uses the literal's exact position.
#[derive(Clone, PartialEq)]
pub(super) struct Decimal {
    pub nearest: Value,
    /// The greatest integer not above the literal, saturated at `i128`.
    floor: i128,
    fraction: bool,
    /// The nearest integer, a half away from zero, saturated at `i128`.
    rounded: i128,
}

impl Decimal {
    pub fn parse(text: &str) -> PgWireResult<Self> {
        let nearest = text
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .ok_or_else(|| pg_error("22003", format!("numeric value out of range: {text}")))?;
        let negative = text.starts_with('-');
        let unsigned = text.trim_start_matches(['+', '-']);
        let (mantissa, exponent) =
            unsigned
                .split_once(['e', 'E'])
                .map_or((unsigned, 0), |(mantissa, exponent)| {
                    let limit = i64::from(i32::MAX);
                    let saturated = if exponent.starts_with('-') {
                        -limit
                    } else {
                        limit
                    };
                    (mantissa, exponent.parse::<i64>().unwrap_or(saturated))
                });
        let (whole, part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits = format!("{whole}{part}");
        let point = exponent.saturating_add(whole.len() as i64);
        let split = point.clamp(0, digits.len() as i64) as usize;
        let fraction = digits[split..].bytes().any(|digit| digit != b'0');
        // A negative point puts zeros before the first digit.
        let half = point >= 0
            && digits[split..]
                .bytes()
                .next()
                .is_some_and(|digit| digit >= b'5');
        let mut magnitude = digits[..split]
            .bytes()
            .try_fold(0_i128, |total, digit| {
                total.checked_mul(10)?.checked_add((digit - b'0').into())
            })
            .unwrap_or(i128::MAX);
        if magnitude != 0 {
            for _ in 0..point.saturating_sub(digits.len() as i64) {
                match magnitude.checked_mul(10) {
                    Some(next) => magnitude = next,
                    None => {
                        magnitude = i128::MAX;
                        break;
                    }
                }
            }
        }
        let rounded = magnitude.saturating_add(i128::from(half));
        Ok(Self {
            nearest: Value::Number(nearest),
            floor: if negative {
                -magnitude - i128::from(fraction)
            } else {
                magnitude
            },
            fraction,
            rounded: if negative { -rounded } else { rounded },
        })
    }

    pub fn rounded(&self) -> i128 {
        self.rounded
    }

    /// How `integer` orders against this literal.
    pub fn order_of(&self, integer: i128) -> Ordering {
        integer.cmp(&self.floor).then(if self.fraction {
            Ordering::Less
        } else {
            Ordering::Equal
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.having.exact_equality")]
    fn decimal_literals_order_integers_exactly() {
        for (text, below, at) in [
            (
                "9007199254740993.0",
                9007199254740992,
                Some(9007199254740993),
            ),
            ("9007199254740993.5", 9007199254740993, None),
            ("-2.5", -3, None),
            ("-2.0", -3, Some(-2)),
            ("0.5e1", 4, Some(5)),
            ("25e-1", 2, None),
            ("1.5E3", 1499, Some(1500)),
            ("0.0", -1, Some(0)),
            ("0.001", 0, None),
            ("1e-99999999999999999999", 0, None),
            ("+7.0", 6, Some(7)),
            ("9223372036854775808", i64::MAX.into(), Some(1 << 63)),
            ("1e30", 10_i128.pow(30) - 1, Some(10_i128.pow(30))),
        ] {
            let literal = Decimal::parse(text).ok().unwrap();
            assert_eq!(literal.order_of(below), Ordering::Less, "{text}");
            let equal = at.unwrap_or(below + 1);
            let expected = if at.is_some() {
                Ordering::Equal
            } else {
                Ordering::Greater
            };
            assert_eq!(literal.order_of(equal), expected, "{text}");
        }
        for (text, rounded) in [
            ("2.5", 3),
            ("-2.5", -3),
            ("2.4999", 2),
            ("0.05", 0),
            ("6e-2", 0),
            ("5e-1", 1),
            ("9007199254740993.0", 9007199254740993),
            ("-9223372036854775808.5", i128::from(i64::MIN) - 1),
        ] {
            assert_eq!(
                Decimal::parse(text).ok().unwrap().rounded(),
                rounded,
                "{text}"
            );
        }
        for text in ["1e300", "-1e300"] {
            let literal = Decimal::parse(text).ok().unwrap();
            let expected = if text.starts_with('-') {
                Ordering::Greater
            } else {
                Ordering::Less
            };
            assert_eq!(literal.order_of(i128::from(i64::MAX)), expected, "{text}");
            assert_eq!(literal.order_of(i128::from(i64::MIN)), expected, "{text}");
        }
    }
}

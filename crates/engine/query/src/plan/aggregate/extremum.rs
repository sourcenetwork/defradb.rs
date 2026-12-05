//! The smallest or largest of a set of JSON numbers, compared exactly.
//!
//! An `f64` holds every integer only up to 2^53, so comparing through it
//! rounds a larger Int, and MIN or MAX would return the rounded value.

use std::cmp::Ordering;

use serde_json::{Number, Value as JsonValue};

/// Which end of the set an [`Extremum`] keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extreme {
    /// The smallest value, for MIN.
    Min,
    /// The largest value, for MAX.
    Max,
}

/// The smallest or largest number offered so far, kept as it was given.
#[derive(Debug, Clone)]
pub struct Extremum {
    extreme: Extreme,
    value: Option<Number>,
    has_float: bool,
}

impl Extremum {
    /// An empty extremum that keeps the given end.
    pub fn new(extreme: Extreme) -> Self {
        Self {
            extreme,
            value: None,
            has_float: false,
        }
    }

    /// Offer a value; anything other than a number is ignored.
    pub fn offer(&mut self, value: &JsonValue) {
        if let JsonValue::Number(number) = value {
            self.offer_number(number);
        }
    }

    /// Offer a number.
    pub fn offer_number(&mut self, number: &Number) {
        self.has_float |= exact_integer(number).is_none();
        let wanted = match self.extreme {
            Extreme::Min => Ordering::Less,
            Extreme::Max => Ordering::Greater,
        };
        let replace = match &self.value {
            None => true,
            Some(current) => compare_numbers(number, current) == wanted,
        };
        if replace {
            self.value = Some(number.clone());
        }
    }

    /// The number kept, as a float when any number offered was a float and the
    /// float holds it exactly, otherwise exactly as it was offered; `null` when
    /// none was.
    pub fn to_json(&self) -> JsonValue {
        match &self.value {
            None => JsonValue::Null,
            Some(number) if self.has_float && float_is_exact(number) => float_json(number),
            Some(number) => JsonValue::Number(number.clone()),
        }
    }

    /// The number kept, as an integer when it has no fraction and fits an
    /// `i64`, otherwise as a float; `null` when none was offered.
    pub fn to_integral_json(&self) -> JsonValue {
        match &self.value {
            None => JsonValue::Null,
            Some(number) if exact_integer(number).is_some() => JsonValue::Number(number.clone()),
            Some(number) => {
                let float = number.as_f64().unwrap_or(0.0);
                if float == float.floor() && (-TWO_POW_63..TWO_POW_63).contains(&float) {
                    JsonValue::Number((float as i64).into())
                } else {
                    float_json(number)
                }
            }
        }
    }
}

/// `i64` holds `[-2^63, 2^63)`; both ends are exact `f64`s.
const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;

/// Whether the number survives conversion to `f64` unchanged: every float
/// does, an integer only when it lies on the `f64` grid.
fn float_is_exact(number: &Number) -> bool {
    match exact_integer(number) {
        Some(integer) => integer as f64 as i128 == integer,
        None => true,
    }
}

fn float_json(number: &Number) -> JsonValue {
    number
        .as_f64()
        .and_then(Number::from_f64)
        .map(JsonValue::Number)
        .unwrap_or(JsonValue::Null)
}

/// Order two JSON numbers by their exact values.
pub fn compare_numbers(a: &Number, b: &Number) -> Ordering {
    match (exact_integer(a), exact_integer(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(a), None) => compare_integer_float(a, b.as_f64().unwrap_or(0.0)),
        (None, Some(b)) => compare_integer_float(b, a.as_f64().unwrap_or(0.0)).reverse(),
        (None, None) => {
            let a = a.as_f64().unwrap_or(0.0);
            let b = b.as_f64().unwrap_or(0.0);
            a.partial_cmp(&b).unwrap_or(Ordering::Equal)
        }
    }
}

fn exact_integer(number: &Number) -> Option<i128> {
    number
        .as_i64()
        .map(i128::from)
        .or_else(|| number.as_u64().map(i128::from))
}

/// Rounding to the nearest `f64` keeps order, so the rounded integer only
/// ties with `float` when `float` is itself an integer, which `i128` holds.
fn compare_integer_float(integer: i128, float: f64) -> Ordering {
    match (integer as f64).partial_cmp(&float) {
        Some(Ordering::Equal) => integer.cmp(&(float as i128)),
        Some(order) => order,
        None => Ordering::Equal,
    }
}

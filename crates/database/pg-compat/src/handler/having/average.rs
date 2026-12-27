use pgwire::error::PgWireResult;
use serde_json::Value;

use super::super::pg_error;
use super::value::integer;

pub(super) enum Average {
    Integer(i128),
    Float(ScaledSum),
}

impl Default for Average {
    fn default() -> Self {
        Self::Integer(0)
    }
}

impl Average {
    pub fn add(&mut self, value: &Value) -> PgWireResult<()> {
        if let (Self::Integer(sum), Some(value)) = (&mut *self, integer(value)) {
            *sum = sum
                .checked_add(value)
                .ok_or_else(|| pg_error("22003", "integer out of range".into()))?;
            return Ok(());
        }
        let number = value
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| pg_error("42804", "AVG requires finite numeric operands".into()))?;
        if let Self::Integer(sum) = self {
            let mut scaled = ScaledSum::default();
            scaled.add(*sum as f64);
            *self = Self::Float(scaled);
        }
        if let Self::Float(sum) = self {
            sum.add(number);
        }
        Ok(())
    }

    pub fn value(&self, count: i64) -> Value {
        if count == 0 {
            return Value::Null;
        }
        let mean = match self {
            Self::Integer(sum) => *sum as f64 / count as f64,
            Self::Float(sum) => sum.mean(count as f64),
        };
        mean.into()
    }
}

#[derive(Default)]
pub(super) struct ScaledSum {
    large: Compensated,
    small: Compensated,
}

impl ScaledSum {
    // Reserve enough exponent bits for an i64 row count. Scaling by a power
    // of two is exact, and sub-unit inputs keep their full exponent range.
    const SCALE: f64 = (1_u128 << 64) as f64;

    fn add(&mut self, value: f64) {
        if value.abs() < 1.0 {
            self.small.add(value);
        } else {
            self.large.add(value / Self::SCALE);
        }
    }

    fn mean(&self, count: f64) -> f64 {
        let large = self.large.total + self.large.correction;
        let small = self.small.total + self.small.correction;
        if large.abs() <= f64::MAX / Self::SCALE {
            (large * Self::SCALE + small) / count
        } else {
            let bound = f64::MAX / Self::SCALE;
            (large / count).clamp(-bound, bound) * Self::SCALE + small / count
        }
    }
}

#[derive(Default)]
struct Compensated {
    total: f64,
    correction: f64,
}

impl Compensated {
    fn add(&mut self, value: f64) {
        let total = self.total + value;
        self.correction += if self.total.abs() >= value.abs() {
            (self.total - total) + value
        } else {
            (value - total) + self.total
        };
        self.total = total;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn average_preserves_residuals_and_finite_endpoints() {
        for (values, expected) in [
            ([1e308, -1e308, 1e-16], 1e-16 / 3.0),
            ([1e-16, 1e308, -1e308], 1e-16 / 3.0),
            ([1e308, 1e-16, -1e308], 1e-16 / 3.0),
            ([f64::MAX; 3], f64::MAX),
        ] {
            let mut average = Average::default();
            for value in values {
                average.add(&Value::from(value)).unwrap();
            }
            assert_eq!(average.value(3), Value::from(expected));
        }
    }
}

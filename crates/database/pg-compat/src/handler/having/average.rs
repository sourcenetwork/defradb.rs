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
            Self::Float(sum) => {
                ((sum.total + sum.correction) / count as f64).clamp(-1.0, 1.0) * sum.scale
            }
        };
        mean.into()
    }
}

#[derive(Default)]
pub(super) struct ScaledSum {
    scale: f64,
    total: f64,
    correction: f64,
}

impl ScaledSum {
    fn add(&mut self, value: f64) {
        let magnitude = value.abs();
        if magnitude > self.scale {
            let ratio = self.scale / magnitude;
            self.total *= ratio;
            self.correction *= ratio;
            self.scale = magnitude;
        }
        if self.scale == 0.0 {
            return;
        }
        // Normalize before addition so even repeated finite endpoints cannot overflow.
        let value = value / self.scale;
        let total = self.total + value;
        self.correction += if self.total.abs() >= value.abs() {
            (self.total - total) + value
        } else {
            (value - total) + self.total
        };
        self.total = total;
    }
}

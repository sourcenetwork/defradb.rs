use pgwire::api::Type;
use pgwire::error::PgWireResult;
use rapidhash::RapidHashSet;
use serde_json::Value;

use super::super::pg_error;
use super::average::Average;
use super::expression::Expression;
use super::memory::Budget;
use super::value::{compare, integer, key, truth};
use crate::bridge::AggFunc;

pub(super) struct Aggregate {
    pub kind: AggFunc,
    pub argument: Option<Expression>,
    pub filter: Option<Expression>,
    pub distinct: bool,
    pub datatype: Type,
}

#[derive(Default)]
pub(super) struct Accumulator {
    count: i64,
    value: Accumulated,
    seen: RapidHashSet<Value>,
}

#[derive(Default)]
enum Accumulated {
    #[default]
    Empty,
    Extreme(Value),
    Sum(Sum),
    Average(Average),
}

/// Integers add exactly, so only the final answer has to fit.
enum Sum {
    Integer(i128),
    Float(f64),
}

impl Sum {
    fn add(&mut self, value: &Value) -> PgWireResult<()> {
        if let (Self::Integer(sum), Some(value)) = (&mut *self, integer(value)) {
            *sum += value;
            return Ok(());
        }
        let value = value
            .as_f64()
            .ok_or_else(|| pg_error("42804", "arithmetic requires numeric operands".into()))?;
        let sum = value
            + match self {
                Self::Integer(sum) => *sum as f64,
                Self::Float(sum) => *sum,
            };
        if !sum.is_finite() {
            return Err(pg_error("22003", "numeric value out of range".into()));
        }
        *self = Self::Float(sum);
        Ok(())
    }

    fn value(&self) -> PgWireResult<Value> {
        match self {
            Self::Integer(sum) => i64::try_from(*sum)
                .map(Value::from)
                .map_err(|_| pg_error("22003", "integer out of range".into())),
            Self::Float(sum) => Ok((*sum).into()),
        }
    }
}

impl Aggregate {
    pub fn accumulate(
        &self,
        state: &mut Accumulator,
        row: &[Value],
        budget: &mut Budget,
    ) -> PgWireResult<()> {
        if let Some(filter) = &self.filter {
            if truth(&filter.evaluate(row, &[], &[])?, "FILTER")? != Some(true) {
                return Ok(());
            }
        }
        let value = self
            .argument
            .as_ref()
            .map(|argument| argument.evaluate(row, &[], &[]))
            .transpose()?
            .unwrap_or_else(|| 1.into());
        if value.is_null() {
            return Ok(());
        }
        if self.distinct {
            let key = key(value.clone());
            if state.seen.contains(&key) {
                return Ok(());
            }
            budget.entry::<Value>(std::slice::from_ref(&key))?;
            state.seen.insert(key);
        }
        state.count = state
            .count
            .checked_add(1)
            .ok_or_else(|| pg_error("22003", "integer out of range".into()))?;
        match self.kind {
            AggFunc::Count => {}
            AggFunc::Sum => {
                if let Accumulated::Sum(sum) = &mut state.value {
                    sum.add(&value)?;
                } else {
                    let mut sum = Sum::Integer(0);
                    sum.add(&value)?;
                    state.value = Accumulated::Sum(sum);
                }
            }
            AggFunc::Avg => {
                if let Accumulated::Average(average) = &mut state.value {
                    average.add(&value)?;
                } else {
                    let mut average = Average::default();
                    average.add(&value)?;
                    state.value = Accumulated::Average(average);
                }
            }
            AggFunc::Min | AggFunc::Max => {
                let replace = match &state.value {
                    Accumulated::Extreme(prior) => {
                        compare(&value, prior)?.is_some_and(|ordering| {
                            if self.kind == AggFunc::Min {
                                ordering.is_lt()
                            } else {
                                ordering.is_gt()
                            }
                        })
                    }
                    _ => true,
                };
                if replace {
                    budget.replace(
                        match &state.value {
                            Accumulated::Extreme(prior) => Some(prior),
                            _ => None,
                        },
                        &value,
                    )?;
                    state.value = Accumulated::Extreme(value)
                }
            }
        }
        Ok(())
    }

    pub fn value(&self, state: &Accumulator) -> PgWireResult<Value> {
        Ok(match self.kind {
            AggFunc::Count => state.count.into(),
            AggFunc::Avg => match &state.value {
                Accumulated::Average(average) => average.value(state.count),
                _ => Value::Null,
            },
            _ => match &state.value {
                Accumulated::Sum(sum) => sum.value()?,
                Accumulated::Extreme(value) => value.clone(),
                _ => Value::Null,
            },
        })
    }
}

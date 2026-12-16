use pgwire::api::Type;
use pgwire::error::PgWireResult;
use rapidhash::RapidHashSet;
use serde_json::Value;

use super::average::Average;
use super::expression::Expression;
use super::value::{arithmetic, compare, key, truth};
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
    Scalar(Value),
    Average(Average),
}

impl Accumulated {
    fn scalar(&self) -> Option<&Value> {
        match self {
            Self::Scalar(value) => Some(value),
            _ => None,
        }
    }
}

impl Aggregate {
    pub fn accumulate(&self, state: &mut Accumulator, row: &[Value]) -> PgWireResult<()> {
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
        if value.is_null() || self.distinct && !state.seen.insert(key(value.clone())) {
            return Ok(());
        }
        state.count = state
            .count
            .checked_add(1)
            .ok_or_else(|| super::super::pg_error("22003", "integer out of range".into()))?;
        match self.kind {
            AggFunc::Count => {}
            AggFunc::Sum => {
                state.value = Accumulated::Scalar(match state.value.scalar() {
                    Some(prior) => {
                        arithmetic(prior, &sqlparser::ast::BinaryOperator::Plus, &value)?
                    }
                    None => value,
                });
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
                let replace = match state.value.scalar() {
                    None => true,
                    Some(prior) => compare(&value, prior)?.is_some_and(|ordering| {
                        if self.kind == AggFunc::Min {
                            ordering.is_lt()
                        } else {
                            ordering.is_gt()
                        }
                    }),
                };
                if replace {
                    state.value = Accumulated::Scalar(value)
                }
            }
        }
        Ok(())
    }

    pub fn value(&self, state: &Accumulator) -> Value {
        match self.kind {
            AggFunc::Count => state.count.into(),
            AggFunc::Avg => match &state.value {
                Accumulated::Average(average) => average.value(state.count),
                _ => Value::Null,
            },
            _ => state.value.scalar().cloned().unwrap_or(Value::Null),
        }
    }
}

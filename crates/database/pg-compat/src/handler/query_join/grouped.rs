use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::mem::{size_of, size_of_val};
use std::sync::Arc;

use chrono::DateTime;
use futures::stream;
use pgwire::api::results::{FieldInfo, QueryResponse, Response};
use pgwire::api::Type;
use pgwire::error::PgWireResult;
use pgwire::messages::data::DataRow;
use rapidhash::fast::RapidHasher;
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use serde_json::{Number, Value};

use super::bind::{Aggregate, GroupedJoin, Output};
use super::{pg_error, JoinRowEncoder, JoinWalker};
use crate::bridge::AggFunc;

// Keys borrow their variable-size payloads from the fetched documents. Charge
// four buckets per live hash entry for spare capacity, tags and small sets.
pub(super) struct Budget(pub usize);

impl Budget {
    #[cfg(test)]
    pub const DEFAULT: Self = Self(crate::DEFAULT_JOIN_MEMORY_BYTES);

    pub(super) fn exceeded() -> pgwire::error::PgWireError {
        pg_error("54000", "JOIN working memory limit exceeded".into())
    }

    pub(super) fn debit(&mut self, bytes: usize) -> PgWireResult<()> {
        self.0 = self.0.checked_sub(bytes).ok_or_else(|| {
            tracing::warn!(
                remaining = self.0,
                requested = bytes,
                "JOIN working memory limit exceeded"
            );
            Self::exceeded()
        })?;
        Ok(())
    }

    // Charge retained storage, including payloads behind the inline Value.
    pub(super) fn document(&mut self, value: &Value) -> PgWireResult<()> {
        match value {
            Value::String(s) => self.debit(s.capacity()),
            Value::Array(items) => {
                self.debit(items.capacity() * size_of::<Value>())?;
                items.iter().try_for_each(|item| self.document(item))
            }
            Value::Object(fields) => {
                for (name, field) in fields {
                    self.debit(name.capacity() + 4 * size_of::<(String, Value)>())?;
                    self.document(field)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

// Only convert integral floats to integers, never the reverse: adjacent
// bigints can have the same double-precision representation.
#[derive(PartialEq, Eq, Hash)]
enum JsonNumber {
    Integer(i128),
    Float(u64),
}

impl From<&Number> for JsonNumber {
    fn from(number: &Number) -> Self {
        if let Some(integer) = number.as_i128() {
            return Self::Integer(integer);
        }
        let float = number.as_f64().expect("JSON numbers are finite");
        // serde_json stores integers from i64::MIN through u64::MAX.
        // The latter rounds up to 2^64, the exclusive upper bound.
        if (i64::MIN as f64..u64::MAX as f64).contains(&float) && float.fract() == 0.0 {
            Self::Integer(float as i128)
        } else {
            Self::Float(float.to_bits())
        }
    }
}

#[derive(Clone, Copy, Eq)]
pub(super) struct Jsonb<'row>(&'row Value);

impl PartialEq for Jsonb<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self.0, other.0) {
            (Value::Number(a), Value::Number(b)) => JsonNumber::from(a) == JsonNumber::from(b),
            (Value::Array(a), Value::Array(b)) => a.iter().map(Jsonb).eq(b.iter().map(Jsonb)),
            (Value::Object(a), Value::Object(b)) => {
                a.len() == b.len()
                    && a.iter().all(|(name, value)| {
                        b.get(name)
                            .is_some_and(|other| Jsonb(value) == Jsonb(other))
                    })
            }
            _ => self.0 == other.0,
        }
    }
}

impl Hash for Jsonb<'_> {
    fn hash<H>(&self, state: &mut H)
    where
        H: Hasher,
    {
        std::mem::discriminant(self.0).hash(state);
        match self.0 {
            Value::Null => (),
            Value::Bool(b) => b.hash(state),
            Value::String(s) => s.hash(state),
            Value::Number(n) => JsonNumber::from(n).hash(state),
            Value::Array(items) => {
                items.len().hash(state);
                for item in items {
                    Jsonb(item).hash(state);
                }
            }
            Value::Object(fields) => {
                // With serde_json's preserve_order, equal objects can iterate
                // differently. Combine whole field hashes without sorting.
                fields.len().hash(state);
                let mut sum = 0_u64;
                for (name, value) in fields {
                    let mut field = RapidHasher::default();
                    name.hash(&mut field);
                    Jsonb(value).hash(&mut field);
                    sum = sum.wrapping_add(field.finish());
                }
                sum.hash(state);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Key<'row> {
    Value(&'row Value),
    Jsonb(Jsonb<'row>),
    Float(u64),
    Instant(DateTime<chrono::FixedOffset>),
}

impl<'row> Key<'row> {
    // SQL bigint/float comparisons promote the integer to double precision.
    // JSON integers can share a float key only if the conversion is exact.
    pub(super) fn on(ty: &Type, other: &Type, value: &'row Value) -> PgWireResult<Self> {
        if matches!(*ty, Type::INT8 | Type::JSONB) && matches!(*other, Type::FLOAT4 | Type::FLOAT8)
        {
            if let Value::Number(n) = value {
                let float = n.as_f64().expect("JSON numbers are finite");
                // i128 also covers u64::MAX rounded up to 2^64.
                if *ty == Type::JSONB && n.as_i128().is_some_and(|i| float as i128 != i) {
                    return Ok(Self::Jsonb(Jsonb(value)));
                }
                return Ok(Self::float(float));
            }
        }
        if *ty == Type::INT8 && *other == Type::JSONB {
            Self::new(&Type::JSONB, value)
        } else {
            Self::new(ty, value)
        }
    }

    fn float(number: f64) -> Self {
        Self::Float(if number == 0.0 { 0 } else { number.to_bits() })
    }

    fn new(ty: &Type, value: &'row Value) -> PgWireResult<Self> {
        if *ty == Type::JSONB {
            return Ok(Self::Jsonb(Jsonb(value)));
        }
        if *ty == Type::TIMESTAMPTZ && !value.is_null() {
            return value
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(Self::Instant)
                .ok_or_else(|| pg_error("22007", "invalid timestamp in JOIN key".into()));
        }
        // A Float can be stored as an integer. Never round an actual bigint.
        if matches!(*ty, Type::FLOAT4 | Type::FLOAT8) {
            if let Some(number) = float_input(ty, value) {
                return Ok(Self::float(number));
            }
        }
        Ok(Self::Value(value))
    }

    // The filter runs against the joined field's representation. Float32
    // documents use the shortest decimal spelling of the narrowed value.
    pub(super) fn write_literal<W>(self, out: W, ty: &Type) -> serde_json::Result<()>
    where
        W: std::io::Write,
    {
        match self {
            Self::Value(value) | Self::Jsonb(Jsonb(value)) => serde_json::to_writer(out, value),
            Self::Instant(instant) => serde_json::to_writer(
                out,
                &instant
                    .to_utc()
                    .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
            ),
            Self::Float(bits) if *ty == Type::FLOAT4 => {
                serde_json::to_writer(out, &(f64::from_bits(bits) as f32))
            }
            Self::Float(bits) if *ty == Type::INT8 => {
                serde_json::to_writer(out, &(f64::from_bits(bits) as i64))
            }
            Self::Float(bits) => serde_json::to_writer(out, &f64::from_bits(bits)),
        }
    }

    fn encode(self, encoder: &mut JoinRowEncoder, field: &FieldInfo) -> PgWireResult<()> {
        match self {
            Self::Value(value) | Self::Jsonb(Jsonb(value)) => encoder.value(Some(value), field),
            Self::Instant(instant) => encoder.text(Some(
                &instant.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
            )),
            Self::Float(bits) if *field.datatype() == Type::FLOAT4 => {
                encoder.scalar(f64::from_bits(bits) as f32, field)
            }
            Self::Float(bits) => encoder.scalar(f64::from_bits(bits), field),
        }
    }
}

// JSON stores a REAL's shortest decimal spelling. Recover its binary32
// value before widening it for comparison or double-precision arithmetic.
fn float_input(ty: &Type, value: &Value) -> Option<f64> {
    let number = value.as_f64()?;
    Some(if *ty == Type::FLOAT4 {
        f64::from(number as f32)
    } else {
        number
    })
}

#[derive(Default)]
struct AggregateState<'row> {
    count: i64,
    // Sum integers exactly, even when the final answer fits but a partial sum does not.
    integer: i128,
    float: f64,
    // AVG only switches from a sum to a running mean if the sum overflows.
    mean_only: bool,
    extreme: Option<&'row Value>,
    seen: Option<RapidHashSet<Key<'row>>>,
}

impl<'row> AggregateState<'row> {
    fn add(
        &mut self,
        agg: &Aggregate<'_>,
        row: &[&'row Value],
        budget: &mut Budget,
    ) -> PgWireResult<()> {
        let Some(input) = &agg.input else {
            self.count += 1;
            return Ok(());
        };
        let value = input.read(row);
        if value.is_null() {
            return Ok(());
        }
        if agg.distinct {
            if !self
                .seen
                .get_or_insert_default()
                .insert(Key::new(&input.ty, value)?)
            {
                return Ok(());
            }
            budget.debit(4 * (size_of::<Key>() + 1))?;
        }
        self.count += 1;
        let invalid = || {
            pg_error(
                "22003",
                format!("invalid aggregate value for {}", input.field),
            )
        };
        match agg.func {
            AggFunc::Count => (),
            AggFunc::Sum | AggFunc::Avg if input.ty == Type::INT8 => {
                self.integer += i128::from(value.as_i64().ok_or_else(invalid)?);
            }
            AggFunc::Sum => {
                self.float += float_input(&input.ty, value).ok_or_else(invalid)?;
                if !self.float.is_finite() {
                    return Err(pg_error("22003", "double precision out of range".into()));
                }
            }
            AggFunc::Avg => {
                let next = float_input(&input.ty, value).ok_or_else(invalid)?;
                let count = self.count as f64;
                if !self.mean_only {
                    let sum = self.float + next;
                    if sum.is_finite() {
                        self.float = sum;
                        return Ok(());
                    }
                    self.float /= count - 1.0;
                    self.mean_only = true;
                }
                // A difference can overflow for opposite signs.
                if self.float.is_sign_positive() == next.is_sign_positive() {
                    self.float += (next - self.float) / count;
                } else {
                    self.float = self.float - self.float / count + next / count;
                }
            }
            AggFunc::Min | AggFunc::Max => {
                let better = if *agg.func == AggFunc::Min {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
                let current = self.extreme.unwrap_or(value);
                let ordering = match input.ty {
                    Type::TIMESTAMPTZ => {
                        let instant = |v: &Value| {
                            v.as_str()
                                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                                .ok_or_else(invalid)
                        };
                        instant(value)?.cmp(&instant(current)?)
                    }
                    Type::TEXT => value
                        .as_str()
                        .ok_or_else(invalid)?
                        .cmp(current.as_str().ok_or_else(invalid)?),
                    Type::INT8 => value
                        .as_i64()
                        .ok_or_else(invalid)?
                        .cmp(&current.as_i64().ok_or_else(invalid)?),
                    _ => value
                        .as_f64()
                        .ok_or_else(invalid)?
                        .partial_cmp(&current.as_f64().ok_or_else(invalid)?)
                        .ok_or_else(invalid)?,
                };
                if self.extreme.is_none() || ordering == better {
                    self.extreme = Some(value);
                }
            }
        }
        Ok(())
    }

    fn finish(
        &self,
        agg: &Aggregate<'_>,
        encoder: &mut JoinRowEncoder,
        field: &FieldInfo,
    ) -> PgWireResult<()> {
        match agg.func {
            AggFunc::Count => encoder.scalar(self.count, field),
            _ if self.count == 0 => encoder.text(None),
            AggFunc::Sum if *field.datatype() == Type::INT8 => {
                let sum = i64::try_from(self.integer)
                    .map_err(|_| pg_error("22003", "bigint out of range".into()))?;
                encoder.scalar(sum, field)
            }
            AggFunc::Avg if agg.input.as_ref().is_some_and(|col| col.ty == Type::INT8) => {
                encoder.scalar(self.integer as f64 / self.count as f64, field)
            }
            AggFunc::Avg if !self.mean_only => {
                encoder.scalar(self.float / self.count as f64, field)
            }
            AggFunc::Avg | AggFunc::Sum => encoder.scalar(self.float, field),
            AggFunc::Min | AggFunc::Max => encoder.value(self.extreme, field),
        }
    }
}

struct Group<'row> {
    position: usize,
    states: Vec<AggregateState<'row>>,
}

impl Group<'_> {
    fn new(
        position: usize,
        key: &[Key<'_>],
        width: usize,
        budget: &mut Budget,
    ) -> PgWireResult<Self> {
        budget.debit(4 * (size_of::<(Vec<Key>, Group)>() + 1) + size_of_val(key))?;
        budget.debit(width * size_of::<AggregateState>())?;
        Ok(Self {
            position,
            states: (0..width).map(|_| AggregateState::default()).collect(),
        })
    }
}

pub(super) async fn encode_grouped_join_rows(
    group: GroupedJoin<'_>,
    walker: &mut JoinWalker<'_>,
    mut budget: Budget,
) -> PgWireResult<Response> {
    let plan = walker.plan;
    let mut groups = RapidHashMap::<Vec<Key>, Group>::new();
    let mut key = Vec::with_capacity(group.keys.len());
    let end = plan.offset.saturating_add(plan.limit);
    let width = group.aggregates.len();
    if group.keys.is_empty() && plan.offset == 0 && plan.limit != 0 {
        // A global aggregate has a result even when the join is empty.
        groups.insert(Vec::new(), Group::new(0, &[], width, &mut budget)?);
    }
    while plan.limit != 0 && walker.advance().await? {
        let row = &walker.row;
        key.clear();
        for col in &group.keys {
            key.push(Key::new(&col.ty, col.read(row))?);
        }
        let index = groups.len();
        let entry = match groups.get_mut(&key) {
            Some(entry) => entry,
            // First-seen ranks never change. Still scan for later matches of
            // retained keys, but do not keep a DISTINCT set outside the page.
            None if index >= end => continue,
            None => {
                let states = if index < plan.offset { 0 } else { width };
                let entry = Group::new(index, &key, states, &mut budget)?;
                groups.entry(key.clone()).or_insert(entry)
            }
        };
        for (state, agg) in entry.states.iter_mut().zip(&group.aggregates) {
            state.add(agg, row, &mut budget)?;
        }
    }

    let schema = Arc::new(group.fields);
    let page_len = groups.len().saturating_sub(plan.offset);
    budget.debit(page_len * size_of::<Option<DataRow>>())?;
    let mut encoder = JoinRowEncoder::new(budget);
    let mut rows = vec![None; page_len];
    for (key, entry) in groups {
        walker.slice.step().await;
        let Some(pos) = entry.position.checked_sub(plan.offset) else {
            continue;
        };
        for (output, field) in group.output.iter().zip(schema.iter()) {
            match output {
                Output::Key(i) => key[*i].encode(&mut encoder, field)?,
                Output::Aggregate(i) => {
                    entry.states[*i].finish(&group.aggregates[*i], &mut encoder, field)?
                }
            }
        }
        rows[pos] = Some(encoder.take_row(schema.len()));
    }
    Ok(Response::Query(QueryResponse::new(
        schema,
        stream::iter(rows.into_iter().flatten().map(Ok)),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn jsonb_keys_hash_equal_numbers_recursively_and_ignore_object_order() {
        for (a, b) in [
            (json!(1), json!(1.0)),
            (json!(0), json!(-0.0)),
            (json!(i64::MIN), json!(-2_f64.powi(63))),
            (
                json!({"items": [1, {"x": -0.0, "y": -2}], "flag": true}),
                json!({"flag": true, "items": [1.0, {"y": -2.0, "x": 0}]}),
            ),
        ] {
            let left = Key::new(&Type::JSONB, &a).unwrap();
            let right = Key::new(&Type::JSONB, &b).unwrap();
            assert!(left == right);
            let hash = |key: Key<'_>| {
                let mut hasher = RapidHasher::default();
                key.hash(&mut hasher);
                hasher.finish()
            };
            assert_eq!(hash(left), hash(right));
        }
    }

    #[test]
    fn jsonb_keys_preserve_integer_precision_and_array_order() {
        for (a, b) in [
            (json!([9_007_199_254_740_993_i64]), json!([2_f64.powi(53)])),
            (json!(u64::MAX), json!(2_f64.powi(64))),
            (json!(1.25), json!(1.5)),
            (json!([1, 2]), json!([2, 1])),
            (json!({"a": 1}), json!({"b": 1})),
        ] {
            assert!(Key::new(&Type::JSONB, &a).unwrap() != Key::new(&Type::JSONB, &b).unwrap());
        }
    }

    #[test]
    fn json_integer_join_requires_an_exact_float_even_at_integer_bounds() {
        for (number, float, matches) in [
            (json!(9_007_199_254_740_992_i64), 2_f64.powi(53), true),
            (json!(9_007_199_254_740_993_i64), 2_f64.powi(53), false),
            (json!(i64::MIN), -2_f64.powi(63), true),
            (json!(i64::MAX), 2_f64.powi(63), false),
            (json!(u64::MAX), 2_f64.powi(64), false),
            (json!(0), -0.0, true),
        ] {
            let value = json!(float);
            for ty in [Type::FLOAT4, Type::FLOAT8] {
                let left = Key::on(&Type::JSONB, &ty, &number).unwrap();
                let right = Key::on(&ty, &Type::JSONB, &value).unwrap();
                assert_eq!(left == right, matches, "{number} = {float} ({ty})");
            }
        }
    }

    #[test]
    fn timestamp_keys_hash_instants_and_keep_subseconds() {
        let values = [
            json!("2020-01-01T00:00:00Z"),
            json!("2020-01-01T01:00:00+01:00"),
            json!("2020-01-01T00:00:00.001Z"),
        ];
        let keys: RapidHashSet<_> = values
            .iter()
            .map(|v| Key::new(&Type::TIMESTAMPTZ, v).unwrap())
            .collect();
        assert_eq!(keys.len(), 2);
        assert!(Key::new(&Type::TIMESTAMPTZ, &json!("not a date")).is_err());
    }

    #[test]
    fn retained_nested_payload_exhausts_join_budget() {
        let mut budget = Budget(2048);
        budget.document(&json!({"items": ["small"]})).unwrap();
        let err = budget
            .document(&json!({"items": ["x".repeat(2048)]}))
            .unwrap_err();
        assert!(matches!(err, pgwire::error::PgWireError::UserError(info) if info.code == "54000"));
    }
}

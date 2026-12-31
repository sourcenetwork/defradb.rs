//! SUM aggregate operation

use serde_json::Value as JsonValue;

use super::AggregateOp;
use super::NumericSourceMeta;

/// Source metadata alias for SUM
pub type SumSourceMeta = NumericSourceMeta;

/// One exact SUM: integers accumulate in `i128`, so cancellation returns to
/// the exact total instead of failing on a partial sum, and a float joins as
/// a float. The result is an integer when every offer was one and it fits
/// `i64`, a finite float when it does not, and `Overflow` only when even
/// `i128` cannot hold the subtotal.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum SumTotal {
    #[default]
    Empty,
    Int(i128),
    /// A floating total. `spelled` records whether any operand was written as
    /// a non-integer, which is what made the old implementation render a
    /// float: a sum of `0.5` and `0.5` prints `1.0`, while the same total
    /// from whole values prints `1`.
    Float {
        total: f64,
        spelled: bool,
    },
    Overflow,
}

impl SumTotal {
    /// Add a JSON number. Whether it was a float in the document is not
    /// recoverable from JSON (a whole `Float64` renders as an integer), so the
    /// integer path is used whenever the number fits `i64`; the sum is exact
    /// either way. A target that stores floats passes `float`, so its whole
    /// values add as floats.
    pub fn offer(&mut self, value: &serde_json::Number) {
        if let Some(value) = value.as_i64() {
            self.offer_int(value);
        } else if let Some(value) = value.as_f64() {
            self.offer_float(value);
        } else {
            *self = Self::Overflow;
        }
    }

    /// Add a number the way its stored field holds it.
    pub fn offer_as(&mut self, value: &serde_json::Number, float: bool) {
        if !float {
            return self.offer(value);
        }
        if let Some(number) = value.as_f64() {
            // A declared Float at 2^63 projects as an unsigned integer token.
            self.add_float(number, value.is_f64());
        } else {
            *self = Self::Overflow;
        }
    }

    /// Add an integer.
    pub fn offer_int(&mut self, value: i64) {
        *self = match *self {
            Self::Empty => Self::Int(i128::from(value)),
            Self::Int(total) => match total.checked_add(i128::from(value)) {
                Some(total) => Self::Int(total),
                None => Self::Overflow,
            },
            Self::Float { total, spelled } => Self::Float {
                total: total + value as f64,
                spelled,
            },
            Self::Overflow => Self::Overflow,
        };
    }

    /// Add a float written as one, which makes the total a float from here on
    /// and renders as a float.
    pub fn offer_float(&mut self, value: f64) {
        self.add_float(value, true);
    }

    /// Add a whole value as a float: the arithmetic is floating, the spelling
    /// is not, as in the floating implementation this replaced.
    pub fn offer_whole_float(&mut self, value: f64) {
        self.add_float(value, false);
    }

    fn add_float(&mut self, value: f64, spelled: bool) {
        *self = match *self {
            Self::Empty => Self::Float {
                total: value,
                spelled,
            },
            Self::Int(total) => Self::Float {
                total: total as f64 + value,
                spelled,
            },
            Self::Float {
                total,
                spelled: before,
            } => Self::Float {
                total: total + value,
                spelled: before || spelled,
            },
            Self::Overflow => Self::Overflow,
        };
    }

    /// The total as JSON, an integral result as an integer: the executor's
    /// rule, which predates the fractional spelling the plan node keeps.
    pub fn to_integral_json(&self) -> JsonValue {
        match *self {
            Self::Float { total, .. } if integral_i64(total).is_some() => {
                JsonValue::Number((total as i64).into())
            }
            _ => self.to_json(),
        }
    }

    /// The total as a float, for `AVG` to divide.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::Empty => Some(0.0),
            Self::Int(total) => Some(total as f64),
            Self::Float { total, .. } => Some(total),
            Self::Overflow => None,
        }
    }

    /// The total as JSON: an integer when every offer was one and it fits,
    /// a float when the exact total leaves `i64`, null when it left `i128`.
    ///
    /// An integral float still prints as an integer — the spelling the
    /// floating implementation produced before the exact path existed.
    pub fn to_json(&self) -> JsonValue {
        match *self {
            Self::Empty => JsonValue::Number(0.into()),
            Self::Int(total) => match i64::try_from(total) {
                Ok(total) => JsonValue::Number(total.into()),
                Err(_) => serde_json::Number::from_f64(total as f64)
                    .map(JsonValue::Number)
                    .unwrap_or(JsonValue::Null),
            },
            Self::Float { total, spelled } => SumOp::sum_to_json(total, spelled),
            Self::Overflow => JsonValue::Null,
        }
    }
}

/// SUM accumulator: one exact total.
#[derive(Default, Clone)]
pub struct SumAccumulator {
    total: SumTotal,
    /// Whether the target field stores floating-point numbers. A whole
    /// `Float64` is indistinguishable from an `Int` in JSON, so without the
    /// field's schema an ordered float sum (`2^62 + 1 - 2^62`) would be the
    /// exact integer 1 instead of the 0 a float sum produces.
    float: bool,
}

impl SumAccumulator {
    /// An accumulator for a target that stores floats.
    pub fn in_float() -> Self {
        Self {
            total: SumTotal::Empty,
            float: true,
        }
    }

    /// Add the number `value` holds, if it is one. Returns whether it did, so
    /// a carrier that also averages counts only the values it summed.
    pub fn offer(&mut self, value: Option<&JsonValue>) -> bool {
        if let Some(JsonValue::Number(number)) = value {
            self.total.offer_as(number, self.float);
            return true;
        }
        false
    }

    /// The running total, for a carrier that also averages.
    pub fn total(&self) -> SumTotal {
        self.total
    }
}

/// SUM aggregate operation
pub struct SumOp;

impl SumOp {
    /// Share the half-open signed range with Sagax. A fractional input
    /// forces floating spelling even when its total is whole.
    pub(crate) fn sum_to_json(sum: f64, has_float: bool) -> JsonValue {
        if !has_float {
            if let Some(integer) = integral_i64(sum) {
                return JsonValue::from(integer);
            }
        }
        JsonValue::from(sum)
    }
}

impl AggregateOp for SumOp {
    type Accumulator = SumAccumulator;
    type SourceMeta = SumSourceMeta;
    const REQUIRES_FIELD_INDEX: bool = true;

    fn init_accumulator() -> Self::Accumulator {
        SumAccumulator::default()
    }

    fn init_accumulator_as(float: bool) -> Self::Accumulator {
        SumAccumulator {
            float,
            ..SumAccumulator::default()
        }
    }

    fn accumulate(acc: &mut Self::Accumulator, value: Option<&JsonValue>) {
        acc.offer(value);
    }

    /// Every number in the group, exactly: a group of `Int`s sums as an `Int`.
    fn accumulate_from_group<'a, I>(
        acc: &mut Self::Accumulator,
        items: I,
        field_name: &str,
        _group_by: Option<&crate::mapper::GroupBy>,
    ) where
        I: IntoIterator<Item = &'a JsonValue>,
    {
        for item in items {
            Self::accumulate(acc, item.get(field_name));
        }
    }

    fn finalize(acc: &Self::Accumulator) -> JsonValue {
        acc.total.to_json()
    }

    fn kind() -> &'static str {
        "sumNode"
    }

    fn build_explain_sources(sources: &[Self::SourceMeta]) -> Vec<JsonValue> {
        sources
            .iter()
            .map(|s| {
                let mut source_obj = serde_json::Map::new();
                source_obj.insert(
                    "fieldName".to_string(),
                    JsonValue::String(s.field_name.clone()),
                );
                match &s.child_field_name {
                    Some(child_name) => {
                        source_obj.insert(
                            "childFieldName".to_string(),
                            JsonValue::String(child_name.clone()),
                        );
                    }
                    None => {
                        source_obj.insert("childFieldName".to_string(), serde_json::Value::Null);
                    }
                }
                if let Some(ref filter) = s.filter {
                    let conditions = filter.conditions();
                    if conditions.is_empty() {
                        source_obj.insert("filter".to_string(), serde_json::Value::Null);
                    } else {
                        source_obj.insert("filter".to_string(), serde_json::json!(conditions));
                    }
                } else {
                    source_obj.insert("filter".to_string(), serde_json::Value::Null);
                }
                JsonValue::Object(source_obj)
            })
            .collect()
    }
}

/// `total` as the integer it spells, when it is an integral `f64` an `i64`
/// holds — `-2^63` included, which `abs() < i64::MAX` excluded.
fn integral_i64(total: f64) -> Option<i64> {
    let two_pow_63 = -(i64::MIN as f64);
    if total == total.floor() && total >= i64::MIN as f64 && total < two_pow_63 {
        Some(total as i64)
    } else {
        None
    }
}

/// Whether `target` sums a field of `collection` itself that stores floats.
///
/// A target names the collection it sums as its host (`Score` in
/// `_sum(Score: {field: value})`, `GROUP` for a grouped field), or names the
/// field alone when the value is per document. A target of another collection
/// is a relation, whose element schema the caller resolves.
pub fn target_stores_floats(
    collection: &schema::CollectionVersion,
    target: &crate::mapper::AggregateTarget,
) -> bool {
    // A duration is a Float.
    if target.duration.is_some() {
        return true;
    }
    let own = target.host_name.is_empty()
        || target.host_name == "GROUP"
        || target.host_name == collection.name;
    if !own {
        return false;
    }
    target
        .field_name
        .as_deref()
        .and_then(|name| collection.field_by_name(name))
        .is_some_and(|field| stores_floats(&field.kind))
}

/// Whether the physical field an inline aggregate reads stores floats.
///
/// An inline aggregate's value is read from `doc.get(field_index)`, where the
/// index is the target's own name in the scan — not the projected child key a
/// `GROUP` target names. A child alias shadowing its name would otherwise
/// choose arithmetic for a field the aggregate never reads.
pub fn field_index_stores_floats(collection: &schema::CollectionVersion, index: usize) -> bool {
    collection
        .fields
        .get(index)
        .is_some_and(|field| stores_floats(&field.kind))
}

/// [`target_stores_floats`], resolving a `GROUP` target through the inner
/// aggregate it names: `_sum(GROUP: {field: SUM})` sums the child totals, so
/// the child SUM's own target decides the arithmetic.
pub fn target_stores_floats_in(
    select: &crate::mapper::Select,
    collection: &schema::CollectionVersion,
    target: &crate::mapper::AggregateTarget,
) -> bool {
    use crate::mapper::{AggregateType, Requestable};

    if target.duration.is_some() {
        return true;
    }
    if target.host_name == "GROUP" {
        if let Some(name) = target.field_name.as_deref() {
            // The planner's own rule: a name that is an aggregate's output, or
            // is not a field of the collection, is read from the group array;
            // anything else is read as the field it names. Mirror it, or the
            // type would come from a source the plan does not read.
            let is_aggregate_name = matches!(
                name,
                "COUNT" | "SUM" | "AVG" | "MIN" | "MAX" | "EARLIEST" | "LATEST"
            );
            if !is_aggregate_name && collection.field_by_name(name).is_some() {
                return target_stores_floats(collection, target);
            }

            // The `_group` selections, in query order.
            let groups = || {
                select.fields.iter().filter_map(|field| match field {
                    Requestable::Select(nested) if nested.field.name == "GROUP" => Some(nested),
                    _ => None,
                })
            };
            // The rendered fields come from the first `GROUP` array the
            // planner reads. The planner stops at the first present `groupBy`
            // clause, empty or not, and that alias's computed aggregates are
            // merged in after the rendered fields wherever the renderer
            // computes them.
            // The planner installs the aggregates of the first sibling that
            // carries a `groupBy` clause — it need not be the rendered one.
            let first_clause = groups().find(|nested| nested.group_by.is_some());
            let clause_groups = first_clause
                .and_then(|nested| nested.group_by.as_ref())
                .is_some_and(|group_by| !group_by.fields.is_empty());
            let rendered_group = groups().next();
            // The first clause's aggregates are installed by the planner even
            // when its field list is empty. The renderer computes them on the
            // nested-array path — which the *rendered* alias takes when it
            // carries a nested `_group` — and overwrites the projected keys
            // with them. An empty clause alone is the pass-through path, where
            // the rendered field survives.
            // The renderer looks for the literal render key `GROUP`, which the
            // planner records from the child's *output* name; a child aliased
            // `kids: GROUP { … }` writes a different key, so it takes the
            // pass-through path.
            let nested_render = rendered_group.is_some_and(|nested| {
                nested.fields.iter().any(|inner| match inner {
                    // A nested `_group` under the render key the renderer looks
                    // for takes the nested-array path.
                    Requestable::Select(n) => n.field.output_name() == "GROUP",
                    // So does a scalar aliased to it: the renderer checks the
                    // key, not what produced it.
                    Requestable::Field(f) => f.output_name() == "GROUP",
                    _ => false,
                })
            });
            let aggregate_group = first_clause
                .filter(|_| clause_groups || nested_render)
                .or(rendered_group);
            // The renderer writes the first alias's fields, then overwrites
            // matching keys with the grouped alias's computed aggregates, so a
            // computed aggregate decides over a rendered field of the same
            // name.
            let aggregate = aggregate_group.and_then(|group| {
                group
                    .fields
                    .iter()
                    .find_map(|inner| match inner {
                        Requestable::Aggregate(agg) if agg.output_name() == name => Some(agg),
                        _ => None,
                    })
                    // Every aggregate the renderer computes inline is an
                    // integer count or an integer-preserving total except an
                    // explicit float one, and all of them overwrite a rendered
                    // field of the same name.
                    .filter(|agg| {
                        matches!(
                            agg.aggregate_type,
                            AggregateType::Sum
                                | AggregateType::Min
                                | AggregateType::Max
                                | AggregateType::Count
                        )
                    })
                    .map(|agg| (group, agg))
            });
            if let Some((group, inner)) = aggregate {
                // A computed inline aggregate's value carries the arithmetic of
                // the physical field it read, which is the field at its own
                // target's index — not whatever its child projection aliases
                // that name to. Following the child projection would take the
                // outer sum as an integer while the producer summed floats.
                if let Some(index) = inner
                    .targets
                    .first()
                    .and_then(|target| target.field_name.as_deref())
                    .and_then(|field| collection.fields.iter().position(|f| f.name == field))
                {
                    return field_index_stores_floats(collection, index);
                }
                return inner
                    .targets
                    .first()
                    .is_some_and(|target| target_stores_floats_in(group, collection, target));
            }

            // `sample: value` renders `value` under `sample`; the plan reads
            // that rendered field, so the schema field behind it decides.
            if let Some(source) = rendered_group.and_then(|group| {
                group.fields.iter().find_map(|inner| match inner {
                    Requestable::Field(field) if field.output_name() == name => {
                        Some(field.name.clone())
                    }
                    _ => None,
                })
            }) {
                if let Some(field) = collection.field_by_name(&source) {
                    return stores_floats(&field.kind);
                }
            }
        }
    }
    target_stores_floats(collection, target)
}

/// Whether a field of `kind` stores floating-point numbers. A `Float64` field
/// renders a whole value as a JSON integer, so a sum needs its schema to keep
/// float arithmetic (`2^62 + 1 - 2^62` is `0` in floats, `1` exactly).
pub fn stores_floats(kind: &schema::FieldKind) -> bool {
    use schema::{FieldKind, ScalarKind};
    match kind {
        FieldKind::Scalar(
            ScalarKind::Float32
            | ScalarKind::NillableFloat32
            | ScalarKind::Float64
            | ScalarKind::NillableFloat64,
        ) => true,
        FieldKind::ScalarArray(array) => matches!(
            array.element_kind(),
            ScalarKind::Float32
                | ScalarKind::NillableFloat32
                | ScalarKind::Float64
                | ScalarKind::NillableFloat64
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{SumAccumulator, SumTotal};

    const TWO_POW_53: i64 = 9_007_199_254_740_992;

    fn total(values: &[serde_json::Value]) -> SumTotal {
        let mut accumulator = SumAccumulator::default();
        for value in values {
            accumulator.offer(Some(value));
        }
        accumulator.total()
    }

    /// A sum of `Int`s stays exact past 2^53, where `f64` would tie it with
    /// its neighbours and round the total.
    #[test]
    fn integer_totals_above_two_pow_53_are_exact() {
        assert_eq!(
            total(&[json!(TWO_POW_53), json!(1)]).to_json(),
            json!(TWO_POW_53 + 1)
        );
        assert_eq!(
            total(&[json!(TWO_POW_53 + 1), json!(1)]).to_json(),
            json!(TWO_POW_53 + 2)
        );
        assert_eq!(
            total(&[json!(-TWO_POW_53), json!(1)]).to_json(),
            json!(-TWO_POW_53 + 1)
        );
    }

    /// A partial sum can leave `i64` and come back: only the total decides.
    #[test]
    fn a_total_that_returns_to_the_integer_range_is_exact() {
        assert_eq!(
            total(&[json!(i64::MAX), json!(1), json!(-1)]).to_json(),
            json!(i64::MAX)
        );
        // The treating of integers as integers holds past `i64` too, as a
        // float when the exact total does not fit.
        assert_eq!(
            total(&[json!(i64::MAX), json!(1)]).to_json(),
            json!(i64::MAX as f64 + 1.0)
        );
    }

    /// A target that stores `Float64` adds whole values as floats: in the
    /// stated order `[2^62, 1, -2^62]` cancels to 0, not 1.
    #[test]
    fn a_float_target_cancels_whole_values_in_float() {
        let two_pow_62 = 1i64 << 62;
        let mut exact = SumAccumulator::default();
        let mut float = SumAccumulator::in_float();
        for value in [json!(two_pow_62), json!(1), json!(-two_pow_62)] {
            exact.offer(Some(&value));
            float.offer(Some(&value));
        }
        assert_eq!(exact.total().to_json(), json!(1));
        assert_eq!(float.total().to_json(), json!(0));
        // Every offer was whole: the float sum still prints as an integer.
        assert!(float.total().to_json().is_i64());
    }

    /// A `Float64` field of the queried collection routes its target to the
    /// float path, and an `Int` field does not.
    #[test]
    fn a_float_field_routes_its_target_to_float_sum() {
        use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};

        use crate::mapper::{AggregateTarget, AggregateType};

        let collection = CollectionVersion::new(
            "Score",
            "score-v1",
            "score",
            vec![
                FieldDescription::new(
                    "value",
                    "value",
                    FieldKind::Scalar(ScalarKind::Float64),
                    CType::LwwRegister,
                ),
                FieldDescription::new(
                    "age",
                    "age",
                    FieldKind::Scalar(ScalarKind::Int),
                    CType::LwwRegister,
                ),
            ],
        );
        let mut target = AggregateTarget::with_field("", "value");
        assert!(super::target_stores_floats(&collection, &target));
        target.field_name = Some("age".to_string());
        assert!(!super::target_stores_floats(&collection, &target));
        let _ = AggregateType::Sum;
    }

    /// `SUM(GROUP: {field: SUM})` resolves through the child SUM declared by
    /// the `_group` selection that supplies the rows — never through itself
    /// (which made planning recurse forever) and never through a grandchild.
    #[test]
    fn a_group_sum_resolves_through_the_child_aggregate() {
        use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};

        use crate::mapper::{
            Aggregate, AggregateTarget, AggregateType, Field, Requestable, Select,
        };

        let collection = CollectionVersion::new(
            "Score",
            "score-v1",
            "score",
            vec![FieldDescription::new(
                "value",
                "value",
                FieldKind::Scalar(ScalarKind::Float64),
                CType::LwwRegister,
            )],
        );
        // The outer SUM is declared *before* its GROUP child, as the
        // conformance query does.
        let mut select = Select::new("Score");
        select.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "SUM")],
            filter: None,
            alias: None,
        }));
        let mut group = Select::new("Score");
        group.field = Field::new("GROUP");
        group.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("", "value")],
            filter: None,
            alias: None,
        }));
        select.fields.push(Requestable::Select(Box::new(group)));

        let outer = match &select.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            super::target_stores_floats_in(&select, &collection, &outer),
            "the child SUM sums a Float field, so the outer sum is floating"
        );

        // A physical field the node reads directly decides, whatever a child
        // aggregate shares its name with.
        let mut shadowed = Select::new("Score");
        shadowed.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "age")],
            filter: None,
            alias: None,
        }));
        let mut group = Select::new("Score");
        group.field = Field::new("GROUP");
        group.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Max,
            targets: vec![AggregateTarget::with_field("", "value")],
            filter: None,
            alias: Some("age".to_string()),
        }));
        shadowed.fields.push(Requestable::Select(Box::new(group)));
        let outer = match &shadowed.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            !super::target_stores_floats_in(&shadowed, &collection_ints(), &outer),
            "`age` is an Int field of the document, not the child MAX alias"
        );

        // `sample: value` renders `value` under `sample`: the plan sums the
        // rendered child field, so `value`'s schema decides.
        let mut aliased = Select::new("Score");
        aliased.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "sample")],
            filter: None,
            alias: None,
        }));
        let mut group = Select::new("Score");
        group.field = Field::new("GROUP");
        let mut rendered = Field::new("value");
        rendered.alias = Some("sample".to_string());
        group.fields.push(Requestable::Field(rendered));
        aliased.fields.push(Requestable::Select(Box::new(group)));
        let outer = match &aliased.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            super::target_stores_floats_in(&aliased, &collection, &outer),
            "`sample` renders a Float `value`"
        );

        // An aggregate's output name is read from the group array even when a
        // physical field shares it: `COUNT: age` in a `GROUP` renders the Int
        // `age` under `COUNT`, so the outer sum is exact.
        let mut shadowing = Select::new("Score");
        shadowing.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "COUNT")],
            filter: None,
            alias: None,
        }));
        let mut group = Select::new("Score");
        group.field = Field::new("GROUP");
        group.group_by = Some(crate::mapper::GroupBy {
            fields: vec!["bucket".to_string()],
        });
        let mut count_alias = Field::new("age");
        count_alias.alias = Some("COUNT".to_string());
        group.fields.push(Requestable::Field(count_alias));
        shadowing.fields.push(Requestable::Select(Box::new(group)));
        let outer = match &shadowing.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        // The collection *does* have a `Float64` field called `COUNT`; the
        // group array's `COUNT` is still the rendered Int `age`.
        assert!(
            !super::target_stores_floats_in(&shadowing, &collection_shadowing(), &outer),
            "`COUNT` renders the Int `age`, not the physical `COUNT` field"
        );

        // A second `GROUP` alias cannot decide either: the planner reads the
        // first group's array (`SUM` over an `Int`), and merges only the
        // *grouped* selection's aggregates into it.
        let mut two_groups = Select::new("Score");
        two_groups.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "SUM")],
            filter: None,
            alias: None,
        }));
        let mut first_group = Select::new("Score");
        first_group.field = Field::new("GROUP");
        first_group.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("", "age")],
            filter: None,
            alias: None,
        }));
        two_groups
            .fields
            .push(Requestable::Select(Box::new(first_group)));
        let mut second_group = Select::new("Score");
        second_group.field = Field::new("GROUP");
        second_group.field.alias = Some("other".to_string());
        second_group.group_by = Some(crate::mapper::GroupBy {
            fields: vec!["bucket".to_string()],
        });
        let mut rendered = Field::new("value");
        rendered.alias = Some("SUM".to_string());
        second_group.fields.push(Requestable::Field(rendered));
        two_groups
            .fields
            .push(Requestable::Select(Box::new(second_group)));
        let outer = match &two_groups.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            !super::target_stores_floats_in(&two_groups, &collection_ints(), &outer),
            "the first `GROUP` sums an Int, whatever a second alias renders"
        );

        // The renderer writes the first alias's fields first, then overwrites
        // matching keys with the grouped alias's computed aggregates, so a
        // rendered `SUM: value` loses to a grouped `SUM(age)` and the outer
        // sum of Ints stays exact.
        let mut overwritten = Select::new("Score");
        overwritten.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "SUM")],
            filter: None,
            alias: None,
        }));
        let mut first_group = Select::new("Score");
        first_group.field = Field::new("GROUP");
        let mut rendered = Field::new("value");
        rendered.alias = Some("SUM".to_string());
        first_group.fields.push(Requestable::Field(rendered));
        overwritten
            .fields
            .push(Requestable::Select(Box::new(first_group)));
        let mut grouped = Select::new("Score");
        grouped.field = Field::new("GROUP");
        grouped.group_by = Some(crate::mapper::GroupBy {
            fields: vec!["bucket".to_string()],
        });
        grouped.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("", "age")],
            filter: None,
            alias: None,
        }));
        overwritten
            .fields
            .push(Requestable::Select(Box::new(grouped)));
        let outer = match &overwritten.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            !super::target_stores_floats_in(&overwritten, &collection_ints(), &outer),
            "the grouped `SUM(age)` overwrites the rendered Float `SUM`"
        );

        // `COUNT` is computed as an integer and overwrites a rendered field of
        // the same name too, so a rendered Float `COUNT: value` loses to a
        // grouped `COUNT(GROUP: {})` and the outer sum stays exact.
        let mut counted = Select::new("Score");
        counted.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "COUNT")],
            filter: None,
            alias: None,
        }));
        let mut rendered_group = Select::new("Score");
        rendered_group.field = Field::new("GROUP");
        let mut rendered_count = Field::new("value");
        rendered_count.alias = Some("COUNT".to_string());
        rendered_group
            .fields
            .push(Requestable::Field(rendered_count));
        counted
            .fields
            .push(Requestable::Select(Box::new(rendered_group)));
        let mut grouped = Select::new("Score");
        grouped.field = Field::new("GROUP");
        grouped.group_by = Some(crate::mapper::GroupBy {
            fields: vec!["bucket".to_string()],
        });
        grouped.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Count,
            targets: vec![AggregateTarget::with_field("GROUP", "")],
            filter: None,
            alias: None,
        }));
        counted.fields.push(Requestable::Select(Box::new(grouped)));
        let outer = match &counted.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            !super::target_stores_floats_in(&counted, &collection, &outer),
            "a computed `COUNT` is an integer, and overwrites the rendered Float `COUNT`"
        );

        // The same read through `groupBy: []`: the renderer groups by nothing
        // and takes its pass-through path, so the rendered Float `COUNT`
        // survives and the outer sum must accumulate in floats.
        let mut empty_group_by = counted.clone();
        let Some(Requestable::Select(grouped)) = empty_group_by.fields.iter_mut().find(
            |field| matches!(field, Requestable::Select(nested) if nested.group_by.is_some()),
        ) else {
            unreachable!()
        };
        grouped.group_by = Some(crate::mapper::GroupBy { fields: Vec::new() });
        assert!(
            super::target_stores_floats_in(&empty_group_by, &collection, &outer),
            "an empty `groupBy` leaves the rendered Float field in place"
        );

        // An empty clause followed by a nonempty one: the planner stops at the
        // first present clause, so the renderer still passes the rows through
        // and the rendered Float `COUNT` decides — the later alias's computed
        // `COUNT` never reaches the output.
        let mut empty_then_grouped = empty_group_by.clone();
        let mut later = Select::new("Score");
        later.field = Field::new("GROUP");
        later.group_by = Some(crate::mapper::GroupBy {
            fields: vec!["bucket".to_string()],
        });
        later.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Count,
            targets: vec![AggregateTarget::with_field("GROUP", "")],
            filter: None,
            alias: None,
        }));
        empty_then_grouped
            .fields
            .push(Requestable::Select(Box::new(later)));
        assert!(
            super::target_stores_floats_in(&empty_then_grouped, &collection, &outer),
            "the first present clause is the empty one, so the rendered field survives"
        );

        // A sibling *relation* whose field shares the name must not decide:
        // only the `GROUP` selection supplies the rows.
        let mut sibling_relation = Select::new("Score");
        sibling_relation
            .fields
            .push(Requestable::Aggregate(Aggregate {
                aggregate_type: AggregateType::Sum,
                targets: vec![AggregateTarget::with_field("GROUP", "sample")],
                filter: None,
                alias: None,
            }));
        let mut relation = Select::new("Score");
        relation.field = Field::new("author");
        let mut author_name = Field::new("age");
        author_name.alias = Some("sample".to_string());
        relation.fields.push(Requestable::Field(author_name));
        sibling_relation
            .fields
            .push(Requestable::Select(Box::new(relation)));
        let mut group = Select::new("Score");
        group.field = Field::new("GROUP");
        let mut rendered = Field::new("value");
        rendered.alias = Some("sample".to_string());
        group.fields.push(Requestable::Field(rendered));
        sibling_relation
            .fields
            .push(Requestable::Select(Box::new(group)));
        let outer = match &sibling_relation.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            super::target_stores_floats_in(&sibling_relation, &collection, &outer),
            "the `GROUP` selection's `sample` is the Float `value`"
        );

        // A sibling `_group` selection that merely reuses the name must not
        // decide either.
        let mut sibling = Select::new("Score");
        sibling.field = Field::new("other");
        sibling.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("", "age")],
            filter: None,
            alias: Some("SUM".to_string()),
        }));
        let mut with_sibling = Select::new("Score");
        with_sibling.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "SUM")],
            filter: None,
            alias: None,
        }));
        with_sibling
            .fields
            .push(Requestable::Select(Box::new(sibling)));
        let mut group = Select::new("Score");
        group.field = Field::new("GROUP");
        group.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("", "value")],
            filter: None,
            alias: None,
        }));
        with_sibling
            .fields
            .push(Requestable::Select(Box::new(group)));
        let outer = match &with_sibling.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            super::target_stores_floats_in(&with_sibling, &collection, &outer),
            "the `GROUP` child decides, not an earlier sibling relation"
        );

        // A child that keeps a `Float` field's own values decides too: MIN and
        // MAX of a whole float render as integers.
        let mut select = Select::new("Score");
        select.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "MAX")],
            filter: None,
            alias: None,
        }));
        let mut group = Select::new("Score");
        group.field = Field::new("GROUP");
        group.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Max,
            targets: vec![AggregateTarget::with_field("", "value")],
            filter: None,
            alias: Some("MAX".to_string()),
        }));
        select.fields.push(Requestable::Select(Box::new(group)));
        let outer = match &select.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            super::target_stores_floats_in(&select, &collection, &outer),
            "a MAX of a Float field is a whole float rendered as an integer"
        );

        // A grandchild `SUM` over an `Int` field must not be consulted: the
        // child that supplies the rows is the one that counts.
        let mut select = Select::new("Score");
        select.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "SUM")],
            filter: None,
            alias: None,
        }));
        let mut child = Select::new("Score");
        child.field = Field::new("GROUP");
        child.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("", "value")],
            filter: None,
            alias: None,
        }));
        let mut grandchild = Select::new("Score");
        grandchild.field = Field::new("GROUP");
        grandchild.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("", "age")],
            filter: None,
            alias: Some("SUM".to_string()),
        }));
        child.fields.push(Requestable::Select(Box::new(grandchild)));
        select.fields.push(Requestable::Select(Box::new(child)));

        let outer = match &select.fields[0] {
            Requestable::Aggregate(agg) => agg.targets[0].clone(),
            _ => unreachable!(),
        };
        assert!(
            super::target_stores_floats_in(&select, &collection, &outer),
            "the child SUM over `value` decides, not the grandchild over `age`"
        );
    }

    /// `-2^63` is representable and still spells as an integer — through the
    /// exact renderer and the executors' integral one.
    #[test]
    fn the_lowest_integer_still_spells_as_one() {
        let mut total = SumAccumulator::default();
        total.offer(Some(&json!(i64::MIN)));
        assert_eq!(total.total().to_json(), json!(i64::MIN));

        let mut float = SumAccumulator::in_float();
        float.offer(Some(&json!(i64::MIN)));
        assert_eq!(float.total().to_json(), json!(i64::MIN));
        assert!(float.total().to_json().is_i64());

        // A fractional operand makes the total fractional-spelled, but an
        // integral result still renders as an integer on the executor path.
        let mut rounded = SumAccumulator::in_float();
        rounded.offer(Some(&json!(i64::MIN)));
        rounded.offer(Some(&json!(0.5)));
        assert!(rounded.total().to_integral_json().is_i64());
        assert_eq!(rounded.total().to_integral_json(), json!(i64::MIN));
    }

    /// A target that names its own collection (`_sum(Score: {field: value})`)
    /// is the same field, and routes to the float path too; a relation target
    /// is another collection's.
    #[test]
    fn a_target_naming_its_own_collection_is_routed() {
        use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};

        use crate::mapper::AggregateTarget;

        let collection = CollectionVersion::new(
            "Score",
            "score-v1",
            "score",
            vec![FieldDescription::new(
                "value",
                "value",
                FieldKind::Scalar(ScalarKind::Float64),
                CType::LwwRegister,
            )],
        );
        for host in ["", "Score", "GROUP"] {
            let target = AggregateTarget::with_field(host, "value");
            assert!(
                super::target_stores_floats(&collection, &target),
                "{host:?} names this collection"
            );
        }
        let related = AggregateTarget::with_field("Book", "value");
        assert!(!super::target_stores_floats(&collection, &related));
    }

    /// A float written as a fraction still renders as one: `0.5 + 0.5` is
    /// `1.0`, while the same total from whole values is `1`.
    #[test]
    fn a_fractional_operand_keeps_the_float_spelling() {
        let mut fractional = SumAccumulator::in_float();
        fractional.offer(Some(&json!(0.5)));
        fractional.offer(Some(&json!(0.5)));
        assert_eq!(fractional.total().to_json(), json!(1.0));
        assert!(!fractional.total().to_json().is_i64());

        let mut whole = SumAccumulator::in_float();
        whole.offer(Some(&json!(1)));
        whole.offer(Some(&json!(0)));
        assert_eq!(whole.total().to_json(), json!(1));
    }

    /// The schema decides: only a float field takes the float path.
    #[test]
    fn only_a_float_field_stores_floats() {
        use schema::{CType, FieldDescription, FieldKind, ScalarKind};

        let float = FieldDescription::new(
            "score",
            "score",
            FieldKind::Scalar(ScalarKind::Float64),
            CType::LwwRegister,
        );
        let integer = FieldDescription::new(
            "age",
            "age",
            FieldKind::Scalar(ScalarKind::Int),
            CType::LwwRegister,
        );
        assert!(super::stores_floats(&float.kind));
        assert!(!super::stores_floats(&integer.kind));
    }

    /// Once a float joins, the total is a float.
    #[test]
    fn a_float_makes_the_total_a_float() {
        assert_eq!(total(&[json!(1), json!(0.5)]).to_json(), json!(1.5));
        assert_eq!(total(&[json!(1.5), json!(2)]).to_json(), json!(3.5));
    }

    /// A collection whose `Float64` field is named like an aggregate output,
    /// beside an `Int age`.
    fn collection_shadowing() -> schema::CollectionVersion {
        use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};
        CollectionVersion::new(
            "Score",
            "score-v3",
            "score",
            vec![
                FieldDescription::new(
                    "COUNT",
                    "COUNT",
                    FieldKind::Scalar(ScalarKind::Float64),
                    CType::LwwRegister,
                ),
                FieldDescription::new(
                    "age",
                    "age",
                    FieldKind::Scalar(ScalarKind::Int),
                    CType::LwwRegister,
                ),
            ],
        )
    }

    /// A collection with an `Int age` beside its `Float64 value`.
    fn collection_ints() -> schema::CollectionVersion {
        use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};
        CollectionVersion::new(
            "Score",
            "score-v2",
            "score",
            vec![
                FieldDescription::new(
                    "value",
                    "value",
                    FieldKind::Scalar(ScalarKind::Float64),
                    CType::LwwRegister,
                ),
                FieldDescription::new(
                    "age",
                    "age",
                    FieldKind::Scalar(ScalarKind::Int),
                    CType::LwwRegister,
                ),
            ],
        )
    }

    /// An inline aggregate reads the physical field at its target's index, so the
    /// arithmetic follows that field even when a `GROUP` child alias shadows the
    /// name: `SUM(GROUP: {field: COUNT})` beside `GROUP { COUNT: age }` reads the
    /// Float `COUNT` column, not the Int `age` the alias points at.
    #[test]
    fn inline_group_sum_uses_the_physical_field_precision() {
        use crate::mapper::{
            Aggregate, AggregateTarget, AggregateType, Field, GroupBy, Requestable, Select,
        };

        let collection = collection_shadowing();
        assert!(super::field_index_stores_floats(&collection, 0));
        assert!(!super::field_index_stores_floats(&collection, 1));

        // `GROUP(groupBy: [age]) { SUM(GROUP: {field: COUNT}) GROUP { COUNT: age } }`
        let mut group = Select::new("Score");
        group.field = Field::new("GROUP");
        group.group_by = Some(GroupBy {
            fields: vec!["age".to_string()],
        });
        group.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "COUNT")],
            filter: None,
            alias: None,
        }));
        let mut child = Select::new("Score");
        child.field = Field::new("GROUP");
        let mut renamed = Field::new("age");
        renamed.alias = Some("COUNT".to_string());
        child.fields.push(Requestable::Field(renamed));
        group.fields.push(Requestable::Select(Box::new(child)));

        // The producer's own output name, which is what an outer sum names.
        let mut outer = Select::new("Score");
        outer.fields.push(Requestable::Select(Box::new(group)));
        let target = AggregateTarget::with_field("GROUP", "SUM");
        assert!(
            super::target_stores_floats_in(&outer, &collection, &target),
            "the inline producer summed Float `COUNT`, so the outer sum is a Float sum"
        );

        // The same grouping and the same shadowing child, with only the
        // producer's alias and the outer target changed: the alias carries the
        // producer's precision just as its own name does.
        let mut aliased = Select::new("Score");
        aliased.field = Field::new("GROUP");
        aliased.group_by = Some(GroupBy {
            fields: vec!["age".to_string()],
        });
        aliased.fields.push(Requestable::Aggregate(Aggregate {
            aggregate_type: AggregateType::Sum,
            targets: vec![AggregateTarget::with_field("GROUP", "COUNT")],
            filter: None,
            alias: Some("Total".to_string()),
        }));
        let mut child = Select::new("Score");
        child.field = Field::new("GROUP");
        let mut renamed = Field::new("age");
        renamed.alias = Some("COUNT".to_string());
        child.fields.push(Requestable::Field(renamed));
        aliased.fields.push(Requestable::Select(Box::new(child)));

        let mut outer = Select::new("Score");
        outer.fields.push(Requestable::Select(Box::new(aliased)));
        let target = AggregateTarget::with_field("GROUP", "Total");
        assert!(
            super::target_stores_floats_in(&outer, &collection, &target),
            "the producer's alias carries the same precision as its own name"
        );
    }

    /// The nested-array path is the *render key* the renderer looks for: a
    /// child aliased `kids: GROUP { … }` writes `kids`, so it takes the
    /// pass-through path and the rendered field survives.
    #[test]
    fn nested_group_precision_follows_the_render_key() {
        use crate::mapper::{
            Aggregate, AggregateTarget, AggregateType, Field, GroupBy, Requestable, Select,
        };

        let collection = collection_ints();
        let target = AggregateTarget::with_field("GROUP", "SUM");

        // `shown: GROUP { SUM: age <child> }` and
        // `defs: GROUP(groupBy: []) { SUM(GROUP: {field: value}) }`.
        let siblings = |child: Requestable| {
            let mut shown = Select::new("Score");
            shown.field = Field::new("GROUP");
            let mut counted = Field::new("age");
            counted.alias = Some("SUM".to_string());
            shown.fields.push(Requestable::Field(counted));
            shown.fields.push(child);

            let mut defs = Select::new("Score");
            defs.field = Field::new("GROUP");
            defs.group_by = Some(GroupBy { fields: Vec::new() });
            defs.fields.push(Requestable::Aggregate(Aggregate {
                aggregate_type: AggregateType::Sum,
                targets: vec![AggregateTarget::with_field("", "value")],
                filter: None,
                alias: Some("SUM".to_string()),
            }));

            let mut outer = Select::new("Score");
            outer.fields.push(Requestable::Select(Box::new(shown)));
            outer.fields.push(Requestable::Select(Box::new(defs)));
            outer
        };

        // The nested `_group`, once, under either render key.
        let nested = || {
            let mut inner = Select::new("Score");
            inner.field = Field::new("GROUP");
            inner.group_by = Some(GroupBy {
                fields: vec!["age".to_string()],
            });
            inner
        };
        let aliased_select = |alias: Option<&str>| {
            let mut inner = nested();
            inner.field.alias = alias.map(str::to_string);
            Requestable::Select(Box::new(inner))
        };
        let aliased_field = |alias: &str| Requestable::Field(Field::with_alias("value", alias));

        // The renderer looks for `GROUP`: the nested path overwrites the
        // projected `SUM: age` with the installed Float `SUM(value)`.
        assert!(
            super::target_stores_floats_in(&siblings(aliased_select(None)), &collection, &target),
            "the nested path overwrites the projected key with the Float producer"
        );
        // The same selection under `kids` writes that key instead, so the
        // rendered Int `age` survives. Only the alias differs.
        assert!(
            !super::target_stores_floats_in(
                &siblings(aliased_select(Some("kids"))),
                &collection,
                &target
            ),
            "an aliased child leaves the rendered Int field in place"
        );
        // A scalar aliased to the render key takes the same path: the renderer
        // checks the key, not what produced it.
        assert!(
            super::target_stores_floats_in(&siblings(aliased_field("GROUP")), &collection, &target),
            "a scalar under the render key triggers the nested path"
        );
        assert!(
            !super::target_stores_floats_in(&siblings(aliased_field("kids")), &collection, &target),
            "the same scalar under another key leaves the rendered field"
        );
    }
}

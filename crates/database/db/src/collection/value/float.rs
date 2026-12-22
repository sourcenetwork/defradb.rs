//! Native numeric inputs keep their wire spelling until the blocks are built.
//! Comparisons and mutation results instead use the register's declared precision.
use super::super::validation::is_value_compatible_with_kind;
use super::{Collection, Document, FieldKind, NormalValue, ScalarArrayKind, ScalarKind};
use schema::FieldDescription;

pub(crate) fn is_float_register(field: &FieldDescription) -> bool {
    field.crdt_type == schema::CType::LwwRegister
        && match field.kind {
            FieldKind::Scalar(kind) => kind.is_float(),
            FieldKind::ScalarArray(kind) => kind.element_kind().is_float(),
            _ => false,
        }
}

// The wire projection goes through f64 even for integers destined for f32.
fn number(value: &NormalValue) -> Option<f64> {
    use NormalValue::*;
    match value {
        Int(n) | NillableInt(Some(n)) => Some(*n as f64),
        Float64(n) | NillableFloat64(Some(n)) => Some(*n),
        Float32(n) | NillableFloat32(Some(n)) => Some(f64::from(*n)),
        _ => None,
    }
}

fn element(value: &NormalValue, index: usize) -> Option<f64> {
    use NormalValue::*;
    match value {
        IntArray(v) => Some(v[index] as f64),
        Float64Array(v) | NillableFloat64Array(Some(v)) => Some(v[index]),
        Float32Array(v) | NillableFloat32Array(Some(v)) => Some(f64::from(v[index])),
        NillableFloat64ElementArray(v) => v[index],
        NillableFloat32ElementArray(v) => v[index].map(f64::from),
        _ => unreachable!("expected a validated float array"),
    }
}

fn same_number(kind: ScalarKind, a: f64, b: f64) -> bool {
    let equal = if kind.base_kind() == ScalarKind::NillableFloat32 {
        (a as f32).to_bits() == (b as f32).to_bits()
    } else {
        a.to_bits() == b.to_bits()
    };
    equal || (a.is_nan() && b.is_nan())
}

pub(super) fn same_vote(field: &FieldDescription, a: &NormalValue, b: &NormalValue) -> bool {
    // Comparison runs before validation. Incompatible spellings must
    // reach the validator, not disappear as repeats.
    if !is_value_compatible_with_kind(a, &field.kind)
        || !is_value_compatible_with_kind(b, &field.kind)
    {
        return false;
    }
    if a.is_nil() || b.is_nil() {
        return a.is_nil() && b.is_nil();
    }
    match field.kind {
        FieldKind::Scalar(kind) => match (number(a), number(b)) {
            (Some(a), Some(b)) => same_number(kind, a, b),
            _ => false,
        },
        FieldKind::ScalarArray(kind) => {
            // An empty JSON array has no typed length.
            let len = a.scalar_array_len().unwrap_or_default();
            if len != b.scalar_array_len().unwrap_or_default() {
                return false;
            }
            for i in 0..len {
                match (element(a, i), element(b, i)) {
                    (Some(x), Some(y)) if same_number(kind.element_kind(), x, y) => {}
                    (None, None) => {}
                    _ => return false,
                }
            }
            true
        }
        _ => false,
    }
}

impl Collection {
    pub(crate) fn resolve_update_fields(
        &self,
        doc: &mut Document,
        modified: &rapidhash::RapidHashSet<String>,
    ) {
        for name in modified {
            let Some(field) = self.schema().field_by_name(name) else {
                continue;
            };
            if !is_float_register(field) {
                continue;
            }
            let Some(value) = doc.get_mut(name) else {
                continue;
            };
            let input = value.value_mut();
            if input.is_nil() {
                // Materialization omits a cleared register entirely.
                doc.remove(name);
            } else if let FieldKind::ScalarArray(kind) = field.kind {
                resolve_array(input, kind);
            } else if let (FieldKind::Scalar(kind), Some(n)) = (&field.kind, number(input)) {
                *input = if kind.base_kind() == ScalarKind::NillableFloat32 {
                    NormalValue::Float32(n as f32)
                } else {
                    NormalValue::Float64(n)
                };
            }
        }
    }
}

fn resolve_array(input: &mut NormalValue, kind: ScalarArrayKind) {
    use NormalValue::*;
    use ScalarArrayKind as Kind;
    // The untyped reader returns JSON for empty arrays, and only wraps
    // Float64 elements in Option when at least one of them is null.
    if input.scalar_array_len() == Some(0) {
        *input = JsonArray(Vec::new());
        return;
    }
    fn wide(n: i64) -> f64 {
        n as f64
    }
    fn narrow(n: i64) -> f32 {
        wide(n) as f32
    }
    *input = match (kind, &mut *input) {
        (Kind::Float32Array, IntArray(v)) => {
            Float32Array(std::mem::take(v).into_iter().map(narrow).collect())
        }
        (Kind::NillableFloat32Array, IntArray(v)) => NillableFloat32ElementArray(
            std::mem::take(v)
                .into_iter()
                .map(narrow)
                .map(Some)
                .collect(),
        ),
        (Kind::NillableFloat32Array, Float32Array(v) | NillableFloat32Array(Some(v))) => {
            NillableFloat32ElementArray(std::mem::take(v).into_iter().map(Some).collect())
        }
        (Kind::Float64Array | Kind::NillableFloat64Array, IntArray(v)) => {
            Float64Array(std::mem::take(v).into_iter().map(wide).collect())
        }
        (Kind::Float64Array, Float32Array(v)) => {
            Float64Array(std::mem::take(v).into_iter().map(f64::from).collect())
        }
        (Kind::NillableFloat64Array, NillableFloat64Array(Some(v))) => {
            Float64Array(std::mem::take(v))
        }
        (Kind::NillableFloat64Array, NillableFloat64ElementArray(v))
            if v.iter().all(Option::is_some) =>
        {
            Float64Array(std::mem::take(v).into_iter().flatten().collect())
        }
        (Kind::Float32Array | Kind::NillableFloat32Array, Float64Array(v)) => {
            document::encoding::retype_float32(
                Float64Array(std::mem::take(v)),
                &FieldKind::ScalarArray(kind),
            )
        }
        _ => return,
    };
}

//! DefraDB dialect, schema mapping, and CRDT fallback decoder for `sagax`.

use std::sync::Arc;

use crdt::Crdts;
use document::NormalValue;
use regolith::sync::Atom;
use sagax::{
    DataType, Dialect, Digest32, FallbackDecoder, FieldId, FuncId, FuncMeta, LayoutId,
    Result as SagaxResult, RowEntry, SagaxError, ScalarValue, StandardDialect,
};
use schema::{FieldKind, ScalarKind};

use super::binding::Bindings;

/// Host dialect wrapping [`StandardDialect`] with a DefraDB-specific digest
/// so plan cache keys and PINC artifacts remain isolated per dialect semantics.
#[derive(Clone, Debug)]
pub struct DefraDialect {
    inner: StandardDialect,
    digest: Digest32,
}

impl Default for DefraDialect {
    fn default() -> Self {
        Self::new()
    }
}

impl DefraDialect {
    /// Construct the DefraDB v1 query dialect.
    pub fn new() -> Self {
        Self {
            inner: StandardDialect::new(),
            digest: Digest32::of(b"defradb-sagax-dialect-v1"),
        }
    }
}

impl Dialect for DefraDialect {
    fn digest(&self) -> Digest32 {
        self.digest
    }

    fn function_meta(&self, id: FuncId) -> Option<&FuncMeta> {
        self.inner.function_meta(id)
    }

    fn eval_scalar(&self, id: FuncId, args: &[ScalarValue]) -> SagaxResult<ScalarValue> {
        self.inner.eval_scalar(id, args)
    }

    fn eval_vector(
        &self,
        id: FuncId,
        cols: &[&[ScalarValue]],
        row_count: usize,
        selection: Option<&[u16]>,
        out: &mut Vec<ScalarValue>,
    ) -> SagaxResult<()> {
        self.inner.eval_vector(id, cols, row_count, selection, out)
    }
}

/// Fallback row decoder used by `sagax` when a stored blob is legacy whole-CBOR
/// or carries custom CRDT parts not handled by `LayoutEncoding::DefraDfv1`.
pub(crate) struct DefraFallbackDecoder {
    bindings: Arc<Atom<Bindings>>,
    crdts: Crdts,
}

impl DefraFallbackDecoder {
    /// Create a fallback decoder resolving layouts through `bindings`.
    pub(crate) fn new(bindings: Arc<Atom<Bindings>>) -> Self {
        Self {
            bindings,
            crdts: Crdts::default(),
        }
    }
}

impl FallbackDecoder for DefraFallbackDecoder {
    fn decode_fallback(
        &self,
        layout_id: LayoutId,
        entry: &RowEntry<'_>,
        wanted: &[FieldId],
    ) -> SagaxResult<Vec<ScalarValue>> {
        let LayoutId::CollectionValue(id) = layout_id else {
            return Err(SagaxError::Layout(
                "stored value uses a layout the query engine cannot read".to_owned(),
            ));
        };
        let binding = self.bindings.load().by_id(id).cloned().ok_or_else(|| {
            SagaxError::Layout("stored value belongs to an unregistered collection".to_owned())
        })?;
        let doc = crdt::stored::document_from_storage(
            entry.value,
            binding.collection.clone(),
            &self.crdts,
        )
        .map_err(|e| SagaxError::Layout(format!("fallback document decode failed: {e}")))?;
        let mut out = Vec::with_capacity(wanted.len());
        for fid in wanted {
            let Some(name) = binding.field_names.get(fid.0 as usize) else {
                out.push(ScalarValue::Null);
                continue;
            };
            match doc.get(name) {
                Some(nv) => out.push(normal_value_to_scalar(nv)?),
                None => out.push(ScalarValue::Null),
            }
        }
        Ok(out)
    }
}

/// Convert a [`ScalarKind`] to a `sagax` [`DataType`] when supported on the
/// zero-copy `DFV\x01` execution path.
pub(crate) fn scalar_kind_to_sagax(kind: &FieldKind) -> Option<DataType> {
    let FieldKind::Scalar(scalar) = kind else {
        return None;
    };
    match scalar {
        ScalarKind::Bool | ScalarKind::NillableBool => Some(DataType::Bool),
        ScalarKind::Int | ScalarKind::NillableInt => Some(DataType::Int64),
        ScalarKind::Float64
        | ScalarKind::NillableFloat64
        | ScalarKind::Float32
        | ScalarKind::NillableFloat32 => Some(DataType::Float64),
        ScalarKind::String | ScalarKind::NillableString => Some(DataType::String),
        ScalarKind::Blob | ScalarKind::NillableBlob => Some(DataType::Bytes),
        // Stored as text, and only ever returned: see [`returned_only`].
        ScalarKind::DateTime | ScalarKind::NillableDateTime => Some(DataType::String),
        ScalarKind::None | ScalarKind::DocID | ScalarKind::Json | ScalarKind::NillableJson | _ => {
            None
        }
    }
}

/// Whether a plan may return a field of this kind but not filter, sort, group or aggregate on
/// it. A `DateTime` is stored as the text it was written with, and a filter matches the moment
/// it names, which bytewise comparison gets wrong once offsets or fractions differ.
pub(crate) fn returned_only(kind: &FieldKind) -> bool {
    matches!(
        kind,
        FieldKind::Scalar(ScalarKind::DateTime | ScalarKind::NillableDateTime)
    )
}

/// Convert a [`NormalValue`] to a [`ScalarValue`].
pub(crate) fn normal_value_to_scalar(nv: &NormalValue) -> SagaxResult<ScalarValue> {
    match nv {
        NormalValue::Null
        | NormalValue::NillableBool(None)
        | NormalValue::NillableInt(None)
        | NormalValue::NillableFloat64(None)
        | NormalValue::NillableFloat32(None)
        | NormalValue::NillableString(None)
        | NormalValue::NillableBytes(None) => Ok(ScalarValue::Null),
        NormalValue::Bool(b) | NormalValue::NillableBool(Some(b)) => Ok(ScalarValue::Bool(*b)),
        NormalValue::Int(i) | NormalValue::NillableInt(Some(i)) => Ok(ScalarValue::Int64(*i)),
        NormalValue::Float64(f) | NormalValue::NillableFloat64(Some(f)) => {
            Ok(ScalarValue::Float64(*f))
        }
        NormalValue::Float32(f) | NormalValue::NillableFloat32(Some(f)) => {
            Ok(ScalarValue::Float64(document::encoding::widen_f32(*f)))
        }
        NormalValue::String(s) | NormalValue::NillableString(Some(s)) => {
            Ok(ScalarValue::String(s.clone()))
        }
        NormalValue::Bytes(b) | NormalValue::NillableBytes(Some(b)) => {
            Ok(ScalarValue::Bytes(b.clone()))
        }
        other => Err(SagaxError::Layout(format!(
            "unsupported NormalValue variant in sagax fallback: {other:?}"
        ))),
    }
}

/// Coerce a JSON literal value into a typed `sagax` parameter value matching `target`.
pub(crate) fn json_to_sagax_param(
    value: &serde_json::Value,
    target: &DataType,
) -> Option<ScalarValue> {
    if value.is_null() {
        return Some(ScalarValue::Null);
    }
    match target {
        DataType::Bool => value.as_bool().map(ScalarValue::Bool),
        DataType::Int64 => {
            if let Some(i) = value.as_i64() {
                Some(ScalarValue::Int64(i))
            } else if let Some(u) = value.as_u64() {
                i64::try_from(u).ok().map(ScalarValue::Int64)
            } else if let Some(f) = value.as_f64() {
                if f.is_finite()
                    && f == f.trunc()
                    && f >= (i64::MIN as f64)
                    && f <= (i64::MAX as f64)
                {
                    Some(ScalarValue::Int64(f as i64))
                } else {
                    None
                }
            } else {
                None
            }
        }
        DataType::Float64 => value
            .as_f64()
            .or_else(|| value.as_i64().map(|i| i as f64))
            .map(ScalarValue::Float64),
        DataType::String => value.as_str().map(|s| ScalarValue::String(s.to_owned())),
        DataType::Bytes => value
            .as_str()
            .map(|s| ScalarValue::Bytes(s.as_bytes().to_vec())),
        _ => None,
    }
}

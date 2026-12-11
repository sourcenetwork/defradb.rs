//! What a lowered query holds in memory, for the byte bound of remembered queries.

use std::mem::size_of;

use document::NormalValue;
use sagax::{JsonValue, KeptPlan, ScalarValue};
use storage::index::Bound;

use super::lower::{IndexPlan, LoweredQuery, OutputField, OutputFieldKind, OutputKind};
use crate::planner::index_selection::{IndexScanParams, IndexScanType};

fn normal_bytes(value: &NormalValue) -> usize {
    size_of::<NormalValue>() + serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

fn bound_bytes(bound: &Bound) -> usize {
    match bound {
        Bound::Inclusive(value) | Bound::Exclusive(value) => normal_bytes(value),
        _ => 0,
    }
}

fn scan_type_bytes(scan: &IndexScanType) -> usize {
    match scan {
        IndexScanType::ExactMatch { values } => values.iter().map(normal_bytes).sum(),
        IndexScanType::PrefixScan { prefix_values, .. } => {
            prefix_values.iter().map(normal_bytes).sum()
        }
        IndexScanType::RangeScan {
            prefix_values,
            lower,
            upper,
            ..
        } => {
            prefix_values.iter().map(normal_bytes).sum::<usize>()
                + bound_bytes(lower)
                + bound_bytes(upper)
        }
        IndexScanType::InScan {
            values,
            suffix_values,
        } => values.iter().chain(suffix_values).map(normal_bytes).sum(),
        IndexScanType::OrScan { branches } => {
            branches.len() * size_of::<IndexScanType>()
                + branches.iter().map(scan_type_bytes).sum::<usize>()
        }
    }
}

fn scan_params_bytes(params: &IndexScanParams) -> usize {
    params.index_name.len()
        + scan_type_bytes(&params.scan_type)
        + params.value_filter.as_ref().map_or(0, |filter| {
            use crate::planner::index_selection::ScanValueFilter::{Ilike, Like, Nilike, Nlike};
            match filter {
                Like(pattern) | Nlike(pattern) | Ilike(pattern) | Nilike(pattern) => pattern.len(),
            }
        })
        + params.cursor_seek.as_ref().map_or(0, |seek| {
            seek.seek_key.len()
                + seek.boundary_doc_id.as_ref().map_or(0, String::len)
                + seek.expected_index_name.len()
        })
}

fn json_bytes(value: &JsonValue) -> usize {
    size_of::<JsonValue>()
        + match value {
            JsonValue::String(text) => text.len(),
            JsonValue::Array(items) => items.iter().map(json_bytes).sum(),
            JsonValue::Object(entries) => entries
                .iter()
                .map(|(key, item)| size_of::<String>() + key.len() + json_bytes(item))
                .sum(),
            _ => 0,
        }
}

fn param_bytes(value: &ScalarValue) -> usize {
    size_of::<ScalarValue>()
        + match value {
            ScalarValue::String(text) => text.len(),
            ScalarValue::Bytes(bytes) => bytes.len(),
            ScalarValue::Json(json) => json_bytes(json),
            ScalarValue::List(items) => items.iter().map(param_bytes).sum(),
            ScalarValue::FixedVector(floats) => floats.len() * size_of::<f32>(),
            _ => 0,
        }
}

fn output_bytes(output: &OutputKind) -> usize {
    match output {
        OutputKind::Rows { fields, .. } => {
            fields.len() * size_of::<OutputField>()
                + fields
                    .iter()
                    .map(|field| {
                        field.key.len()
                            + match &field.kind {
                                OutputFieldKind::TypeName(name) => name.len(),
                                _ => 0,
                            }
                    })
                    .sum::<usize>()
        }
        OutputKind::TopLevelAggregate { .. } => 0,
    }
}

fn index_plan_bytes(plan: &IndexPlan) -> usize {
    size_of::<IndexPlan>() + scan_params_bytes(&plan.params)
}

impl LoweredQuery {
    /// The bytes this query holds beyond its own size.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.collection_name.len()
            + self.version_id.len()
            + self.plan_bytes.len()
            + self.params.iter().map(param_bytes).sum::<usize>()
            + output_bytes(&self.output)
            + self.index_scan.as_ref().map_or(0, index_plan_bytes)
            // vertexia: the engine does not report a kept plan's record size; charged as four times the plan bytes plus 1 KiB, exact once the kept plan reports its bytes
            + size_of::<KeptPlan>() + 4 * self.plan_bytes.len() + 1024
    }
}

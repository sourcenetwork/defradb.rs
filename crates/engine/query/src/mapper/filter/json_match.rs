//! JSON matching utilities - evaluate filters against JSON values

use rapidhash::RapidHashSet;
use serde_json::{Map, Value as JsonValue};

use super::eval::{blob_identity, eval_op};
use super::filter_impl::Filter;
use super::op::FilterOp;
use crate::error::{QueryError, Result};

/// Whether `key` names one of the Blobs this JSON object compares by identity.
fn is_blob(blobs: Option<&RapidHashSet<String>>, key: &str) -> bool {
    blobs.is_some_and(|blobs| blobs.contains(key))
}

/// The operator conditions of a Blob field, with each expected value projected
/// to the `{hash, size}` identity a Blob is compared by.
fn blob_conditions(conditions: &Map<String, JsonValue>) -> Map<String, JsonValue> {
    conditions
        .iter()
        .map(|(operator, expected)| (operator.clone(), blob_identity(expected)))
        .collect()
}

impl Filter {
    /// Evaluate the filter's conditions directly against a scalar JSON value.
    ///
    /// Used for inline array aggregate filters where each array element is tested
    /// against operator conditions like `{_gt: 0}` or `{_and: [{_gt: -2}, {_lt: 2}]}`.
    ///
    /// Null values don't match comparison filters (they are excluded from aggregation).
    pub fn matches_scalar_value(&self, value: &JsonValue) -> Result<bool> {
        self.matches_scalar_value_at_depth(value, 0)
    }

    fn matches_scalar_value_at_depth(&self, value: &JsonValue, depth: usize) -> Result<bool> {
        self.check_depth(depth)?;

        if self.conditions().is_empty() {
            return Ok(true);
        }
        // Null scalar values don't pass comparison filters in inline array context
        if value.is_null() {
            return Ok(false);
        }
        for (key, expected) in self.conditions() {
            if let Some(op) = FilterOp::parse(key) {
                match op {
                    FilterOp::And => {
                        let arr = expected
                            .as_array()
                            .ok_or_else(|| QueryError::invalid_filter("_and requires array"))?;
                        for item in arr {
                            let sub = item.as_object().ok_or_else(|| {
                                QueryError::invalid_filter("_and items must be objects")
                            })?;
                            let f = Filter::from_conditions_with_max_depth(
                                sub.clone(),
                                self.max_depth(),
                            );
                            if !f.matches_scalar_value_at_depth(value, depth + 1)? {
                                return Ok(false);
                            }
                        }
                    }
                    FilterOp::Or => {
                        let arr = expected
                            .as_array()
                            .ok_or_else(|| QueryError::invalid_filter("_or requires array"))?;
                        let mut any_match = false;
                        for item in arr {
                            let sub = item.as_object().ok_or_else(|| {
                                QueryError::invalid_filter("_or items must be objects")
                            })?;
                            let f = Filter::from_conditions_with_max_depth(
                                sub.clone(),
                                self.max_depth(),
                            );
                            if f.matches_scalar_value_at_depth(value, depth + 1)? {
                                any_match = true;
                                break;
                            }
                        }
                        if !any_match {
                            return Ok(false);
                        }
                    }
                    FilterOp::Not => {
                        let sub = expected
                            .as_object()
                            .ok_or_else(|| QueryError::invalid_filter("_not requires object"))?;
                        let f =
                            Filter::from_conditions_with_max_depth(sub.clone(), self.max_depth());
                        if f.matches_scalar_value_at_depth(value, depth + 1)? {
                            return Ok(false);
                        }
                    }
                    _ => {
                        if !eval_op(value, op, expected)? {
                            return Ok(false);
                        }
                    }
                }
            } else {
                return Err(QueryError::invalid_filter(format!(
                    "unknown operator in scalar filter: {}",
                    key
                )));
            }
        }
        Ok(true)
    }

    /// Evaluate the filter against a JSON object (document).
    ///
    /// Used for relation aggregate filters where each related document is tested
    /// against field-based conditions like `{rating: {_gt: 4.8}}`.
    ///
    /// Unlike `matches_scalar_value` which only handles operator conditions,
    /// this method handles:
    /// - Field-based conditions: `{rating: {_gt: 4.8}}` extracts `rating` from the object
    /// - Operator-only conditions: `{_gt: 4.8}` (falls back to matches_scalar_value)
    /// - Compound conditions: `{_and: [...]}`, `{_or: [...]}`, `{_not: {...}}`
    pub fn matches_json_object(&self, obj: &JsonValue) -> Result<bool> {
        self.matches_json_object_at_depth(obj, 0, None)
    }

    /// [`Self::matches_json_object`] for an object drawn from a collection whose
    /// `blobs` fields hold a Blob: those compare by the identity of their bytes,
    /// as they do in the mapping-driven filter path.
    pub fn matches_json_object_with_blobs(
        &self,
        obj: &JsonValue,
        blobs: &RapidHashSet<String>,
    ) -> Result<bool> {
        self.matches_json_object_at_depth(obj, 0, Some(blobs))
    }

    fn matches_json_object_at_depth(
        &self,
        obj: &JsonValue,
        depth: usize,
        blobs: Option<&RapidHashSet<String>>,
    ) -> Result<bool> {
        self.check_depth(depth)?;

        if self.conditions().is_empty() {
            return Ok(true);
        }

        for (key, expected) in self.conditions() {
            if let Some(op) = FilterOp::parse(key) {
                // Operator condition
                match op {
                    FilterOp::And => {
                        let arr = expected
                            .as_array()
                            .ok_or_else(|| QueryError::invalid_filter("_and requires array"))?;
                        for item in arr {
                            let sub = item.as_object().ok_or_else(|| {
                                QueryError::invalid_filter("_and items must be objects")
                            })?;
                            let f = Filter::from_conditions_with_max_depth(
                                sub.clone(),
                                self.max_depth(),
                            );
                            if !f.matches_json_object_at_depth(obj, depth + 1, blobs)? {
                                return Ok(false);
                            }
                        }
                    }
                    FilterOp::Or => {
                        let arr = expected
                            .as_array()
                            .ok_or_else(|| QueryError::invalid_filter("_or requires array"))?;
                        let mut any_match = false;
                        for item in arr {
                            let sub = item.as_object().ok_or_else(|| {
                                QueryError::invalid_filter("_or items must be objects")
                            })?;
                            let f = Filter::from_conditions_with_max_depth(
                                sub.clone(),
                                self.max_depth(),
                            );
                            if f.matches_json_object_at_depth(obj, depth + 1, blobs)? {
                                any_match = true;
                                break;
                            }
                        }
                        if !any_match {
                            return Ok(false);
                        }
                    }
                    FilterOp::Not => {
                        let sub = expected
                            .as_object()
                            .ok_or_else(|| QueryError::invalid_filter("_not requires object"))?;
                        let f =
                            Filter::from_conditions_with_max_depth(sub.clone(), self.max_depth());
                        if f.matches_json_object_at_depth(obj, depth + 1, blobs)? {
                            return Ok(false);
                        }
                    }
                    _ => {
                        // Direct operator on the object itself - use scalar matching
                        if !eval_op(obj, op, expected)? {
                            return Ok(false);
                        }
                    }
                }
            } else {
                // Field-based condition: key is a field name
                // A Blob compares by the identity of its bytes; a JSON field's
                // object is still compared whole.
                let blob = is_blob(blobs, key);
                let field_value = obj
                    .as_object()
                    .and_then(|o| o.get(key))
                    .unwrap_or(&JsonValue::Null);
                let field_value = if blob {
                    blob_identity(field_value)
                } else {
                    field_value.clone()
                };

                // expected should be an object with operator conditions
                if let Some(conditions_obj) = expected.as_object() {
                    // Check if the nested conditions are operators or field-based
                    // If they're operators, use matches_scalar_value on the field value
                    // If they're field-based, recursively use matches_json_object
                    let has_field_conditions =
                        conditions_obj.keys().any(|k| FilterOp::parse(k).is_none());
                    // A Blob's expected value is projected to the same identity its
                    // stored value was, so `{_eq: {hash, size, …}}` compares by bytes.
                    let conditions = if blob {
                        blob_conditions(conditions_obj)
                    } else {
                        conditions_obj.clone()
                    };
                    let f = Filter::from_conditions_with_max_depth(conditions, self.max_depth());
                    if has_field_conditions {
                        // Nested field access - recursively match. The nested object
                        // belongs to another collection, whose Blobs this set does
                        // not name.
                        if !f.matches_json_object_at_depth(&field_value, depth + 1, None)? {
                            return Ok(false);
                        }
                    } else {
                        // Operator conditions on the field value
                        if !f.matches_scalar_value_at_depth(&field_value, depth + 1)? {
                            return Ok(false);
                        }
                    }
                } else {
                    // Direct equality check: {field: value}
                    let expected = if blob {
                        blob_identity(expected)
                    } else {
                        expected.clone()
                    };
                    if field_value != expected {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }
}

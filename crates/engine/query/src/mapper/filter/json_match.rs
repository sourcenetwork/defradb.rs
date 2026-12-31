//! JSON matching utilities - evaluate filters against JSON values

use serde_json::Value as JsonValue;

use super::eval::eval_op;
use super::filter_impl::Filter;
use super::op::FilterOp;
use crate::error::{QueryError, Result};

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
                    FilterOp::And | FilterOp::Or | FilterOp::Not if expected.is_null() => continue,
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

    fn matches_any_object(&self, items: &[JsonValue], depth: usize) -> Result<bool> {
        for item in items.iter().filter(|item| item.is_object()) {
            if self.matches_json_object_at_depth(item, depth)? {
                return Ok(true);
            }
        }
        Ok(false)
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
        self.matches_json_object_at_depth(obj, 0)
    }

    fn matches_json_object_at_depth(&self, obj: &JsonValue, depth: usize) -> Result<bool> {
        self.check_depth(depth)?;

        if self.conditions().is_empty() {
            return Ok(true);
        }

        for (key, expected) in self.conditions() {
            if let Some(op) = super::op::value_operator(key, obj) {
                // Operator condition
                match op {
                    FilterOp::And | FilterOp::Or | FilterOp::Not if expected.is_null() => continue,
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
                            if !f.matches_json_object_at_depth(obj, depth + 1)? {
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
                            if f.matches_json_object_at_depth(obj, depth + 1)? {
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
                        if f.matches_json_object_at_depth(obj, depth + 1)? {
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
                let field_value = obj
                    .as_object()
                    .and_then(|o| o.get(key))
                    .unwrap_or(&JsonValue::Null);

                // A property predicate on an object list must hold on one member.
                // In particular, `_count` here is a property, not the list length.
                if let (Some(items), Some(ops)) = (field_value.as_array(), expected.as_object()) {
                    if super::op::has_nested_fields(ops, field_value) {
                        let filter =
                            Filter::from_conditions_with_max_depth(ops.clone(), self.max_depth());
                        if !filter.matches_any_object(items, depth + 1)? {
                            return Ok(false);
                        }
                        continue;
                    }
                }

                // expected should be an object with operator conditions
                if let Some(conditions_obj) = expected.as_object() {
                    let f = Filter::from_conditions_with_max_depth(
                        conditions_obj.clone(),
                        self.max_depth(),
                    );
                    // Logical keys alone say nothing about the fields inside them.
                    if field_value.is_object() || f.has_field_conditions() {
                        if !f.matches_json_object_at_depth(field_value, depth + 1)? {
                            return Ok(false);
                        }
                    } else {
                        // Operator conditions on the field value
                        if !f.matches_scalar_value_at_depth(field_value, depth + 1)? {
                            return Ok(false);
                        }
                    }
                } else {
                    // Direct equality check: {field: value}
                    if field_value != expected {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }
}

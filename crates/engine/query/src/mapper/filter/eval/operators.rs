//! Filter operator evaluation - comparison, equality, and pattern matching

use chrono::{DateTime, Utc};
use serde_json::Value as JsonValue;

use crate::error::{QueryError, Result};
use crate::mapper::filter::FilterOp;

/// Check if two JSON values are equal.
/// Handles type coercion for numbers and datetime strings.
pub fn values_equal(a: &JsonValue, b: &JsonValue) -> bool {
    match (a, b) {
        (JsonValue::Null, JsonValue::Null) => true,
        (JsonValue::Bool(a), JsonValue::Bool(b)) => a == b,
        (JsonValue::Number(a), JsonValue::Number(b)) => {
            // Integer/integer is exact however large; anything else only ties
            // when the exact comparison does, so 2^53 + 1 is not 2^53.
            if let (Some(a), Some(b)) = (a.as_i64(), b.as_i64()) {
                a == b
            } else {
                crate::plan::aggregate::compare_numbers(a, b) == std::cmp::Ordering::Equal
            }
        }
        (JsonValue::String(a), JsonValue::String(b)) => {
            // Try direct string comparison first
            if a == b {
                return true;
            }
            // Try parsing as datetime values - stored values are in UTC format,
            // filter values may have timezone offsets. Both represent the same time
            // if they parse to the same UTC timestamp.
            datetimes_equal(a, b)
        }
        (JsonValue::Array(a), JsonValue::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| values_equal(a, b))
        }
        (JsonValue::Object(a), JsonValue::Object(b)) => {
            // Objects are equal if they have the same keys with equal values
            if a.len() != b.len() {
                return false;
            }
            a.iter()
                .all(|(key, val_a)| b.get(key).is_some_and(|val_b| values_equal(val_a, val_b)))
        }
        _ => false,
    }
}

/// Project a Blob's value to the `{hash, size}` identity a filter compares,
/// and a list of them element by element. Anything else is unchanged: a JSON
/// object with `hash` and `size` keys is still compared whole.
pub fn blob_identity(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Array(items) => JsonValue::Array(items.iter().map(blob_identity).collect()),
        JsonValue::Object(object) => match (object.get("hash"), object.get("size")) {
            (Some(hash), Some(size)) => {
                let identity: serde_json::Map<String, JsonValue> = [
                    ("hash".to_string(), hash.clone()),
                    ("size".to_string(), size.clone()),
                ]
                .into_iter()
                .collect();
                JsonValue::Object(identity)
            }
            _ => value.clone(),
        },
        _ => value.clone(),
    }
}

/// Try to compare two strings as datetime values.
/// Returns true if both can be parsed as RFC 3339 datetime strings and represent the same time.
pub fn datetimes_equal(a: &str, b: &str) -> bool {
    let a_dt: Option<DateTime<Utc>> = a.parse().ok();
    let b_dt: Option<DateTime<Utc>> = b.parse().ok();
    match (a_dt, b_dt) {
        (Some(a), Some(b)) => a == b,
        _ => false, // If either isn't a valid datetime, they're not equal
    }
}

/// Compare two values for ordering.
/// Implements Go DefraDB semantics:
/// - null vs null → Equal (null == null)
/// - null vs non-null → None (null document values are excluded from comparisons)
/// - non-null vs null → Greater (filter value is null, any non-null value is greater)
pub fn compare(a: &JsonValue, b: &JsonValue) -> Result<Option<std::cmp::Ordering>> {
    match (a, b) {
        // Go DefraDB treats null as smallest value
        // null vs null → Equal
        (JsonValue::Null, JsonValue::Null) => Ok(Some(std::cmp::Ordering::Equal)),
        // value vs null → Greater (any non-null value is greater than null)
        (_, JsonValue::Null) => Ok(Some(std::cmp::Ordering::Greater)),
        // null vs non-null → incomparable (Go DefraDB excludes null documents from comparisons)
        (JsonValue::Null, _) => Ok(None),

        // Number comparisons: support int/float coercion, exactly. Upcasting
        // both to `f64` ties any two integers above 2^53, so a strictly
        // larger one is dropped by `_gt` and kept by `_lte`.
        (JsonValue::Number(a), JsonValue::Number(b)) => {
            if !a.is_f64() && !b.is_f64() {
                return Ok(Some(crate::plan::aggregate::compare_numbers(a, b)));
            }
            let a_val = a.as_f64().ok_or_else(|| {
                QueryError::invalid_filter(format!("number {} cannot be compared", a))
            })?;
            let b_val = b.as_f64().ok_or_else(|| {
                QueryError::invalid_filter(format!("number {} cannot be compared", b))
            })?;
            // A float beside an integer beyond the `f64` grid needs the exact
            // comparator too; a NaN stays incomparable, which is false.
            match a_val.partial_cmp(&b_val) {
                Some(std::cmp::Ordering::Equal)
                    if crate::plan::aggregate::compare_numbers(a, b)
                        != std::cmp::Ordering::Equal =>
                {
                    Ok(Some(crate::plan::aggregate::compare_numbers(a, b)))
                }
                other => Ok(other),
            }
        }

        // String comparisons - try datetime parsing first, then fall back to lexicographic
        (JsonValue::String(a), JsonValue::String(b)) => {
            // Try parsing as datetime values for proper temporal comparison
            let a_dt: Option<DateTime<Utc>> = a.parse().ok();
            let b_dt: Option<DateTime<Utc>> = b.parse().ok();
            match (a_dt, b_dt) {
                (Some(a_time), Some(b_time)) => Ok(Some(a_time.cmp(&b_time))),
                _ => Ok(Some(a.cmp(b))), // Fall back to lexicographic comparison
            }
        }

        // Type mismatch handling:
        // - If filter value is a number but stored value isn't, return None (no match)
        //   This is the "AllTypes" case where we have mixed-type JSON fields
        // - If filter value is string, bool, object, or array, return an error
        //   Go DefraDB only allows numeric comparisons with _gt/_ge/_lt/_le
        (_, JsonValue::Number(_)) => {
            // Filter value is number, but stored value type doesn't match
            // Return no match instead of error
            Ok(None)
        }
        // String filter values are NOT valid for comparison operators
        (_, JsonValue::String(_)) => Err(QueryError::UnexpectedType {
            property: "condition".to_string(),
            actual: go_type_name(b),
        }),
        // Error case: filter value (b) is an invalid type for comparison
        // Use Go-compatible error format: "unexpected type. Property: condition, Actual: <type>"
        _ => Err(QueryError::UnexpectedType {
            property: "condition".to_string(),
            actual: go_type_name(b),
        }),
    }
}

/// Get Go-compatible type name for a JSON value
pub fn go_type_name(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "nil".to_string(),
        JsonValue::Bool(_) => "bool".to_string(),
        JsonValue::Number(_) => "float64".to_string(),
        JsonValue::String(_) => "string".to_string(),
        JsonValue::Array(_) => "[]interface {}".to_string(),
        JsonValue::Object(_) => "map[string]interface {}".to_string(),
    }
}

/// Evaluate a single filter operator against actual and expected values.
pub fn eval_op(actual: &JsonValue, op: FilterOp, expected: &JsonValue) -> Result<bool> {
    match op {
        FilterOp::Eq => Ok(values_equal(actual, expected)),
        FilterOp::Ne => Ok(!values_equal(actual, expected)),
        // Comparison operators: None (from null or NaN) returns false (Go DefraDB behavior)
        FilterOp::Gt => compare(actual, expected).map(|opt| opt.is_some_and(|ord| ord.is_gt())),
        FilterOp::Gte => compare(actual, expected).map(|opt| opt.is_some_and(|ord| ord.is_ge())),
        FilterOp::Lt => compare(actual, expected).map(|opt| opt.is_some_and(|ord| ord.is_lt())),
        FilterOp::Lte => compare(actual, expected).map(|opt| opt.is_some_and(|ord| ord.is_le())),
        FilterOp::In => {
            let arr = expected
                .as_array()
                .ok_or_else(|| QueryError::invalid_filter("_in requires array"))?;
            Ok(arr.iter().any(|v| values_equal(actual, v)))
        }
        FilterOp::Nin => {
            let arr = expected
                .as_array()
                .ok_or_else(|| QueryError::invalid_filter("_nin requires array"))?;
            Ok(!arr.iter().any(|v| values_equal(actual, v)))
        }
        FilterOp::Like => like_match(actual, expected, false, false),
        FilterOp::Nlike => like_match(actual, expected, true, false),
        FilterOp::Ilike => like_match(actual, expected, false, true),
        FilterOp::Nilike => like_match(actual, expected, true, true),
        FilterOp::Contains => {
            // Array field contains the expected value
            // Null fields never match (standard database behavior)
            if actual.is_null() {
                return Ok(false);
            }
            let arr = actual
                .as_array()
                .ok_or_else(|| QueryError::invalid_filter("_contains requires array field"))?;
            Ok(arr.iter().any(|v| values_equal(v, expected)))
        }
        FilterOp::ContainedIn => {
            // All elements of actual array are in expected array (actual is subset of expected)
            // Null fields never match (standard database behavior)
            if actual.is_null() {
                return Ok(false);
            }
            let actual_arr = actual
                .as_array()
                .ok_or_else(|| QueryError::invalid_filter("_contained_in requires array field"))?;
            let expected_arr = expected
                .as_array()
                .ok_or_else(|| QueryError::invalid_filter("_contained_in requires array value"))?;
            Ok(actual_arr
                .iter()
                .all(|v| expected_arr.iter().any(|e| values_equal(v, e))))
        }
        FilterOp::HasKey => {
            // Object/map has the specified key
            // Null fields never match (standard database behavior)
            if actual.is_null() {
                return Ok(false);
            }
            let key = expected
                .as_str()
                .ok_or_else(|| QueryError::invalid_filter("_has_key requires string key"))?;
            let obj = actual
                .as_object()
                .ok_or_else(|| QueryError::invalid_filter("_has_key requires object field"))?;
            Ok(obj.contains_key(key))
        }
        FilterOp::Any => {
            // Return true if ANY element matches the nested condition
            // Null or non-array field → no match (matches Go DefraDB behavior for JSON fields)
            let arr = match actual.as_array() {
                Some(a) => a,
                None => return Ok(false), // Non-array doesn't have any matching elements
            };
            // Empty array → no match (no elements to match)
            if arr.is_empty() {
                return Ok(false);
            }
            // Expected is a nested condition object like {_gt: 70}
            let nested_filter = expected
                .as_object()
                .ok_or_else(|| QueryError::invalid_filter("_any requires object condition"))?;
            for elem in arr {
                if eval_conditions_on_value(elem, nested_filter)? {
                    return Ok(true); // Found match
                }
            }
            Ok(false)
        }
        FilterOp::All => {
            // Return true if ALL elements match the nested condition
            // Non-array field → false (no elements, but not vacuous truth - matches Go behavior)
            let arr = match actual.as_array() {
                Some(a) => a,
                None => return Ok(false), // Non-array fails _all
            };
            // Empty array → vacuous truth (all zero elements match)
            if arr.is_empty() {
                return Ok(true);
            }
            let nested_filter = expected
                .as_object()
                .ok_or_else(|| QueryError::invalid_filter("_all requires object condition"))?;
            for elem in arr {
                if !eval_conditions_on_value(elem, nested_filter)? {
                    return Ok(false); // Found non-match
                }
            }
            Ok(true)
        }
        FilterOp::None => {
            // Return true if NO elements match the nested condition
            // Non-array field → false (not an array, so _none doesn't apply - Go behavior)
            let arr = match actual.as_array() {
                Some(a) => a,
                None => return Ok(false), // Non-array excluded from _none results
            };
            // Empty array → true (no elements match)
            if arr.is_empty() {
                return Ok(true);
            }
            let nested_filter = expected
                .as_object()
                .ok_or_else(|| QueryError::invalid_filter("_none requires object condition"))?;
            for elem in arr {
                if eval_conditions_on_value(elem, nested_filter)? {
                    return Ok(false); // Found match → fail
                }
            }
            Ok(true)
        }
        FilterOp::And | FilterOp::Or | FilterOp::Not => Err(QueryError::invalid_filter(
            "logical operator not allowed in a condition on one value",
        )),
    }
}

/// Evaluate a filter condition against a single JSON value (used by array element operators).
///
/// For example, when evaluating `{_gt: 70}` against `85`, this method checks if 85 > 70.
pub fn eval_conditions_on_value(
    value: &JsonValue,
    conditions: &serde_json::Map<String, JsonValue>,
) -> Result<bool> {
    for (op_str, expected) in conditions {
        let op = FilterOp::parse(op_str).ok_or_else(|| {
            QueryError::invalid_filter(format!("unknown operator in array condition: {}", op_str))
        })?;
        if !eval_op(value, op, expected)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// SQL LIKE pattern matching
fn like_match(
    actual: &JsonValue,
    pattern: &JsonValue,
    negate: bool,
    case_insensitive: bool,
) -> Result<bool> {
    // Null and non-string values can't match a LIKE pattern.
    // For _like: false (no match). For _nlike: true (doesn't match the pattern).
    if actual.is_null() {
        return Ok(negate);
    }

    let op_name = if case_insensitive { "_ilike" } else { "_like" };

    let actual_str = match actual.as_str() {
        Some(s) => s,
        None => return Ok(negate),
    };
    let pattern_str = pattern.as_str().ok_or_else(|| {
        QueryError::invalid_filter(format!("{} requires string pattern", op_name))
    })?;

    // Apply case transformation if case-insensitive
    let (actual_cmp, pattern_cmp): (std::borrow::Cow<str>, std::borrow::Cow<str>) =
        if case_insensitive {
            (
                actual_str.to_lowercase().into(),
                pattern_str.to_lowercase().into(),
            )
        } else {
            (actual_str.into(), pattern_str.into())
        };

    // SQL LIKE pattern matching following Go DefraDB behavior:
    // - '%' matches zero or more characters
    // - '_' is treated as literal (matches Go behavior)
    // - Supports arbitrary combinations of '%' wildcards
    let matches = like_pattern_match(&actual_cmp, &pattern_cmp);

    Ok(if negate { !matches } else { matches })
}

/// SQL LIKE pattern matching with `%` as wildcard for zero or more characters.
/// `_` is treated as a literal character (matches Go DefraDB behavior).
pub fn like_pattern_match(text: &str, pattern: &str) -> bool {
    let text_bytes = text.as_bytes();
    let pattern_bytes = pattern.as_bytes();
    let p_len = pattern_bytes.len();

    // dp[j] = true means text[0..i] matches pattern[0..j]
    let mut dp = vec![false; p_len + 1];
    dp[0] = true;

    // Initialize: leading '%' can match empty string
    for j in 0..p_len {
        if pattern_bytes[j] == b'%' {
            dp[j + 1] = dp[j];
        } else {
            break;
        }
    }

    for &text_byte in text_bytes {
        let mut prev = dp[0];
        dp[0] = false;
        for j in 0..p_len {
            let temp = dp[j + 1];
            if pattern_bytes[j] == b'%' {
                // '%' matches zero or more chars: either skip '%' (dp[j]) or extend match (dp[j+1])
                dp[j + 1] = dp[j] || dp[j + 1];
            } else if text_byte == pattern_bytes[j] {
                dp[j + 1] = prev;
            } else {
                dp[j + 1] = false;
            }
            prev = temp;
        }
    }

    dp[p_len]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{blob_identity, compare, eval_op, values_equal, FilterOp};

    const TWO_POW_53: i64 = 9_007_199_254_740_992;

    /// Upcasting to `f64` ties every integer above 2^53; a strictly larger
    /// one must still compare greater, so `_gt` keeps it and `_lte` drops it.
    #[test]
    fn integers_above_two_pow_53_compare_exactly() {
        let lower = json!(TWO_POW_53);
        let higher = json!(TWO_POW_53 + 1);
        assert!(!eval_op(&lower, FilterOp::Gt, &higher).unwrap());
        assert!(eval_op(&higher, FilterOp::Gt, &lower).unwrap());
        assert!(!eval_op(&higher, FilterOp::Lte, &lower).unwrap());
        assert!(eval_op(&lower, FilterOp::Lt, &higher).unwrap());
        assert!(!values_equal(&lower, &higher));
        // 2^53 itself is exactly representable, its successor is not: the
        // float beside it rounds back down.
        assert!(values_equal(&json!(TWO_POW_53), &json!(TWO_POW_53 as f64)));
        assert!(!values_equal(&higher, &json!((TWO_POW_53 + 1) as f64)));
        assert_eq!(
            compare(&higher, &lower).unwrap().map(|o| o.is_gt()),
            Some(true)
        );
    }

    fn identity(hash: &str, size: i64) -> serde_json::Value {
        json!({ "hash": hash, "size": size })
    }

    fn matches(actual: &serde_json::Value, op: FilterOp, expected: &serde_json::Value) -> bool {
        let actual = blob_identity(actual);
        eval_op(&actual, op, &blob_identity(expected)).unwrap()
    }

    #[test]
    fn a_blob_equals_the_value_holding_its_hash_and_size() {
        let stored = json!({ "hash": "bafy", "size": 307200, "bytes": "AAEC" });
        assert!(matches(&stored, FilterOp::Eq, &identity("bafy", 307200)));
    }

    #[test]
    fn a_blob_whose_hash_differs_is_not_equal() {
        let stored = json!({ "hash": "bafy", "size": 307200 });
        assert!(!matches(&stored, FilterOp::Eq, &identity("bafz", 307200)));
    }

    #[test]
    fn a_blob_whose_size_differs_is_not_equal() {
        let stored = json!({ "hash": "bafy", "size": 307200 });
        assert!(!matches(&stored, FilterOp::Eq, &identity("bafy", 307201)));
    }

    #[test]
    fn a_blob_is_in_a_list_holding_its_identity() {
        let stored = json!({ "hash": "bafy", "size": 307200 });
        let listed = json!([identity("bafz", 10), identity("bafy", 307200)]);
        assert!(matches(&stored, FilterOp::In, &listed));
        assert!(!matches(&stored, FilterOp::Nin, &listed));
    }

    #[test]
    fn a_blob_is_not_in_a_list_holding_another_identity() {
        let stored = json!({ "hash": "bafy", "size": 307200 });
        let listed = json!([identity("bafy", 307201), identity("bafz", 307200)]);
        assert!(!matches(&stored, FilterOp::In, &listed));
        assert!(matches(&stored, FilterOp::Nin, &listed));
    }

    #[test]
    fn a_null_blob_matches_no_identity() {
        let stored = serde_json::Value::Null;
        assert!(!matches(&stored, FilterOp::Eq, &identity("bafy", 307200)));
        assert!(!matches(
            &stored,
            FilterOp::In,
            &json!([identity("bafy", 307200)])
        ));
    }

    #[test]
    fn a_json_object_holding_hash_and_size_still_compares_whole() {
        let stored = json!({ "hash": "bafy", "size": 307200, "note": "kept" });
        assert!(!values_equal(&stored, &identity("bafy", 307200)));
        assert!(values_equal(&stored, &stored));
    }

    #[test]
    fn float_equality_is_exact() {
        assert!(values_equal(&json!(0.0), &json!(0.0)));
        assert!(!values_equal(&json!(1e-300), &json!(0.0)));
        assert!(!values_equal(&json!(2.7755575615628914e-17), &json!(0.0)));
        assert!(!values_equal(
            &json!(1e-300),
            &json!(2.7755575615628914e-17)
        ));
        assert!(values_equal(&json!(1.0), &json!(1)));
    }
}

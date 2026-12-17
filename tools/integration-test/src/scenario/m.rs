//! Constructors for the reserved expectation objects, so a scenario reads as
//! `m::object(json!({..}))` instead of `{"$match": "object", ..}`.

use serde_json::{json, Value};

pub fn object(fields: Value) -> Value {
    json!({"$match": "object", "fields": fields})
}

pub fn optional(value: Value) -> Value {
    json!({"$match": "optional", "value": value})
}

pub fn unordered(items: Value) -> Value {
    json!({"$match": "unordered", "items": items})
}

pub fn contains(items: Value) -> Value {
    json!({"$match": "contains", "items": items})
}

pub fn all(of: Value) -> Value {
    json!({"$match": "all", "of": of})
}

pub fn any_of(of: Value) -> Value {
    json!({"$match": "anyOf", "of": of})
}

/// Matches any value `value` does not match; bindings made inside it are
/// dropped.
pub fn not(value: Value) -> Value {
    json!({"$match": "not", "value": value})
}

pub fn same(name: &str) -> Value {
    json!({"$match": "same", "name": name})
}

pub fn unique(name: &str) -> Value {
    json!({"$match": "unique", "name": name})
}

pub fn cid() -> Value {
    json!({"$match": "cid"})
}

pub fn doc_id() -> Value {
    json!({"$match": "docID"})
}

pub fn nonempty() -> Value {
    json!({"$match": "nonempty"})
}

/// Matches any number above zero, for a value whose exact size is not the
/// point (a relevance score).
pub fn positive() -> Value {
    json!({"$match": "positive"})
}

/// Matches any number of at least `floor`, for a count whose exact size
/// depends on the data's shape (the entries a vector search reads).
pub fn at_least(floor: u64) -> Value {
    json!({"$match": "atLeast", "value": floor})
}

pub fn nonempty_string() -> Value {
    json!({"$match": "nonemptyString"})
}

/// Matches a pinc address of one socket, `<peer id>@<ip>:<port>`.
pub fn pinc_address() -> Value {
    json!({"$match": "pincAddress"})
}

/// Matches a pinc address whose peer ID is the tagged hybrid node ID.
pub fn hybrid_pinc_address() -> Value {
    json!({"$match": "hybridPincAddress"})
}

pub fn length(count: u64) -> Value {
    json!({"$match": "length", "value": count})
}

pub fn substring(text: &str) -> Value {
    json!({"$match": "substring", "value": text})
}

/// Matches the string rendering of a parsed JSON number, not its raw token.
pub fn number_text(text: &str) -> Value {
    json!({"$match": "numberText", "value": text})
}

pub fn json_reference(value: &str) -> Value {
    json!({"$match": "jsonReference", "value": value})
}

pub fn sorted_strings(field: &str) -> Value {
    json!({"$match": "sortedStrings", "field": field})
}

pub fn first_where(field: &str, value: &str, expect: Value) -> Value {
    json!({"$match": "firstWhere", "field": field, "value": value, "expect": expect})
}

pub fn similarity_score(metric: &str, source: Value, vector: Value) -> Value {
    json!({"$match": "similarityScore", "metric": metric, "source": source, "vector": vector})
}

pub fn current_timestamp() -> Value {
    json!({"$match": "currentTimestamp"})
}

pub fn not_plain_cbor_string(value: Value) -> Value {
    json!({"$match": "notPlainCBORString", "value": value})
}

/// Matches an introspection result describing the same schema as `golden`,
/// whatever order its lists come in.
pub fn same_schema(golden: Value) -> Value {
    json!({"$match": "sameSchema", "value": golden})
}

pub fn introspection_types() -> Value {
    json!({"$match": "introspectionTypes"})
}

pub fn explain_scan(metrics: Value) -> Value {
    json!({"$match": "explainScan", "metrics": metrics})
}

pub fn explain_scan_at(metrics: Value, path: Value) -> Value {
    json!({"$match": "explainScan", "metrics": metrics, "path": path})
}

pub fn explain_pattern(pattern: Value) -> Value {
    json!({"$match": "explainPattern", "pattern": pattern})
}

pub fn explain_target(name: &str, include_children: bool, skip: u64, attributes: Value) -> Value {
    json!({
        "$match": "explainTarget",
        "name": name,
        "includeChildren": include_children,
        "skip": skip,
        "attributes": attributes,
    })
}

pub fn branchable_create_graph(name: &str) -> Value {
    json!({"$match": "branchableCreateGraph", "name": name})
}

pub fn r(name: &str) -> Value {
    json!({"$ref": name})
}

pub fn concat<I>(parts: I) -> Value
where
    I: IntoIterator,
    I::Item: Into<Value>,
{
    let parts: Vec<Value> = parts.into_iter().map(Into::into).collect();
    json!({"$concat": parts})
}

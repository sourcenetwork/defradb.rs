//! How a routed scan over a chunk vector index explains itself, like a routed `scanNode`.

use schema::CollectionVersion;
use serde_json::{json, Value as JsonValue};

use super::widen::GaveUp;
use crate::planner::ExecInfo;

pub(super) fn scan(collection: &CollectionVersion) -> JsonValue {
    json!({
        "filter": JsonValue::Null,
        "collectionName": collection.name,
        "collectionID": collection.version_id,
        "prefixes": [format!("/{}", collection.resolved_root_id())],
    })
}

pub(super) fn routed_scan(
    info: &ExecInfo,
    vector_index: Option<&str>,
    gave_up: Option<GaveUp>,
) -> JsonValue {
    let mut obj = json!({
        "iterations": info.iterations,
        "docFetches": info.docs_fetched,
        "fieldFetches": info.fields_fetched,
        "indexFetches": info.indexes_fetched,
    });
    if let Some(name) = vector_index {
        obj["vectorIndex"] = JsonValue::String(name.to_string());
    }
    // A search that gave up read everything, so the index did not answer.
    if let Some(gave_up) = gave_up {
        obj["fallback"] = JsonValue::String(gave_up.name().to_string());
    }
    obj
}

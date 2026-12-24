//! A view that stores its rows (a materialized view, a downsampled
//! collection) computes them once for every caller, so it cannot read a
//! collection under a document policy, whose documents each caller reads
//! differently. A view that reads its sources at read time can.

use std::collections::BTreeSet;

use serde_json::Value;

use super::DefinitionState;
use crate::CollectionVersion;

/// Whether `collection` stores the rows it computes from a source.
fn stores_rows(collection: &CollectionVersion) -> bool {
    (collection.query.is_some() && collection.is_materialized && !collection.is_embedded_only)
        || collection.downsample_source.is_some()
}

/// The first collection under a document policy that `view`'s rows are
/// computed from, directly, through a relation the source query selects or
/// aggregates, or through another view, when `view` stores its rows.
pub fn protected_source_of_stored_view(
    state: &DefinitionState,
    view: &CollectionVersion,
) -> Option<String> {
    if !stores_rows(view) {
        return None;
    }
    let source = view.query.as_ref().or(view.downsample_source.as_ref())?;
    let mut seen = BTreeSet::new();
    protected_in_select(state, &source.query, &mut seen)
}

/// The first collection under a policy that the stored select `select`
/// reads, `seen` holding the collections already walked.
fn protected_in_select(
    state: &DefinitionState,
    select: &Value,
    seen: &mut BTreeSet<String>,
) -> Option<String> {
    let name = select.get("Name").and_then(Value::as_str)?;
    let host = state
        .active_by_name
        .get(name)
        .or_else(|| state.collections.iter().find(|col| col.name == name))?;
    protected_in_collection(state, host, select, seen)
}

fn protected_in_collection(
    state: &DefinitionState,
    host: &CollectionVersion,
    select: &Value,
    seen: &mut BTreeSet<String>,
) -> Option<String> {
    if host.policy.is_some() {
        return Some(host.name.clone());
    }
    if seen.insert(host.collection_id.clone()) {
        let host_source = host.query.as_ref().or(host.downsample_source.as_ref());
        if let Some(found) =
            host_source.and_then(|source| protected_in_select(state, &source.query, seen))
        {
            return Some(found);
        }
    }
    let fields = select.get("Fields").and_then(Value::as_array)?;
    for field in fields {
        let relation = |name: &str| {
            host.field_by_name(name)
                .and_then(|field| state.collection_for_kind(host, &field.kind))
        };
        if field.get("Fields").is_some() {
            let name = field
                .get("Name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(target) = relation(name) {
                let target = target.clone();
                if let Some(found) = protected_in_collection(state, &target, field, seen) {
                    return Some(found);
                }
            }
        }
        for target in field
            .get("Targets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let name = target
                .get("HostName")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(found) = relation(name)
                .and_then(|target| target.policy.is_some().then(|| target.name.clone()))
            {
                return Some(found);
            }
        }
    }
    None
}

/// The error text for a stored view `view` that reads `collection`.
pub fn stored_view_over_policy(view: &str, collection: &str) -> String {
    format!(
        "a view that stores its rows cannot read a collection with a document policy, since each caller reads other documents of it; a view with @materialized(if: false) reads them for each caller. View: {view}, Collection: {collection}"
    )
}

/// Matches the stored-view rule on every collection of `new_state`.
pub(super) fn validate_stored_view_reads_no_policy(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    new_state
        .collections
        .iter()
        .filter_map(|view| {
            protected_source_of_stored_view(new_state, view)
                .map(|collection| stored_view_over_policy(&view.name, &collection))
        })
        .collect()
}

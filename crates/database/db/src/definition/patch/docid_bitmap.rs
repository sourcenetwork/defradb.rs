use rapidhash::{RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use serde_json::Value;

use crate::error::{Error, Result};

type Versions = RapidHashMap<String, CollectionVersion>;

/// Record affected versions, leaving operation values to the JSON Patch engine.
pub(super) fn track(
    op: &Value,
    before: &Versions,
    after: &Versions,
    affected: &mut RapidHashSet<String>,
) {
    let kind = op.get("op").and_then(Value::as_str).unwrap_or_default();
    if !matches!(kind, "add" | "replace" | "remove" | "copy" | "move") {
        return;
    }
    if let Some(path) = op.get("path").and_then(Value::as_str) {
        if let Some(version) = flag_version(path) {
            affected.insert(version.to_owned());
        } else if kind != "remove" {
            if let Some(version) = path.strip_prefix('/').filter(|id| !id.contains('/')) {
                // Replacing an existing version affects its root. A new version
                // is affected only when it opts in; an unflagged new version of
                // a flagged root is refused by root-consistency validation.
                if before.contains_key(version)
                    || after
                        .get(version)
                        .is_some_and(|version| version.docid_bitmap)
                {
                    affected.insert(version.to_owned());
                }
            }
        }
    }
    if kind == "move" {
        if let Some(version) = op
            .get("from")
            .and_then(Value::as_str)
            .and_then(flag_version)
        {
            affected.insert(version.to_owned());
        }
    }
}

fn flag_version(path: &str) -> Option<&str> {
    path.strip_prefix('/')?
        .strip_suffix("/DocIDBitmap")
        .filter(|version| !version.contains('/'))
}

/// Propagate final affected-version values and return roots whose bitmap must go.
pub(super) fn apply_docid_bitmap_to_every_version(
    patched: &mut Versions,
    previous: &Versions,
    affected: &RapidHashSet<String>,
) -> Result<Vec<u32>> {
    let mut written = RapidHashMap::default();
    for version in affected.iter().filter_map(|id| patched.get(id)) {
        if written
            .get(&version.collection_id)
            .is_some_and(|flag| *flag != version.docid_bitmap)
        {
            return Err(Error::InvalidPatch(format!(
                "a patch cannot give one collection's versions different @docIDBitmap values. Collection: {}",
                version.name
            )));
        }
        written.insert(version.collection_id.clone(), version.docid_bitmap);
    }
    if written.is_empty() {
        return Ok(Vec::new());
    }
    let roots: RapidHashMap<_, _> = previous
        .values()
        .map(|version| (version.collection_id.as_str(), version.resolved_root_id()))
        .collect();
    let mut disabled = Vec::new();
    for version in patched.values_mut() {
        let Some(flag) = written.get(&version.collection_id).copied() else {
            continue;
        };
        version.docid_bitmap = flag;
        if !flag {
            if let Some(root) = roots.get(version.collection_id.as_str()) {
                if !disabled.contains(root) {
                    disabled.push(*root);
                }
            }
        }
    }
    Ok(disabled)
}

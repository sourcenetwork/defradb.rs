//! Whether a collection an SDL defines is one that already exists.

use std::borrow::Borrow;

use crate::{CollectionVersion, FieldKind, IndexDescription, IndexKind};

/// What adding a collection does when an active collection of the same name
/// already exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IfExists {
    /// Refuse with `collection already exists`, as Go does.
    #[default]
    Refuse,
    /// Keep the existing collection and return it when its definition is the
    /// same; refuse when it differs.
    KeepSame,
}

/// Whether `new`, parsed beside `new_pool`, defines what `existing`, stored
/// beside `existing_pool`, defines.
///
/// IDs are left out because a collection keeps its ID across patches, while
/// an SDL describing its current fields parses to a fresh one. Relations are
/// compared by the name of the collection they point to.
///
/// A DiskANN index is compared by the `lBuild` it runs with, and an SDL that
/// omits `lBuild` parses to the current default (64). A collection created
/// while the default was 100 stored 100, which the omitting SDL still names,
/// so a stored 100 also matches an SDL that says 64. The allowance is per
/// index: an SDL that spells out `lBuild: 64` against a stored 100 is kept as
/// the same, while a stored 64 against an SDL that says 100 is different.
pub fn same_definition(
    new: &CollectionVersion,
    new_pool: &[CollectionVersion],
    existing: &CollectionVersion,
    existing_pool: &[CollectionVersion],
) -> bool {
    let new = shape(new, new_pool);
    let existing = shape(existing, existing_pool);
    same_shaped_definition(&new, &existing)
}

/// `new` and `existing` both shaped: equal outside their indexes, and each
/// index equal to the one of the same name, with the DiskANN `lBuild`
/// allowance applied index by index.
fn same_shaped_definition(new: &CollectionVersion, existing: &CollectionVersion) -> bool {
    if new.indexes.len() != existing.indexes.len() {
        return false;
    }
    if !new
        .indexes
        .iter()
        .zip(&existing.indexes)
        .all(|(new_index, existing_index)| same_index(new_index, existing_index))
    {
        return false;
    }
    let without_indexes = |version: &CollectionVersion| CollectionVersion {
        indexes: Vec::new(),
        ..version.clone()
    };
    without_indexes(new) == without_indexes(existing)
}

/// `new_index` and `existing_index` are the same index: their name, fields,
/// and every parameter, with the DiskANN `lBuild` allowance between the two.
fn same_index(new_index: &IndexDescription, existing_index: &IndexDescription) -> bool {
    if new_index.name != existing_index.name
        || new_index.id != existing_index.id
        || new_index.fields != existing_index.fields
        || new_index.unique != existing_index.unique
    {
        return false;
    }
    match (&new_index.kind, &existing_index.kind) {
        (Some(IndexKind::Vector(new_vector)), Some(IndexKind::Vector(existing_vector))) => {
            existing_vector.same_l_build_as_new(new_vector)
        }
        (new_kind, existing_kind) => new_kind == existing_kind,
    }
}

/// `version` with what its store or its history assigns cleared and every
/// list in name order.
fn shape(version: &CollectionVersion, pool: &[CollectionVersion]) -> CollectionVersion {
    // Compare in the form the store keeps, so what storing drops or fills in
    // does not count as a difference.
    let mut shaped = serde_json::to_value(version)
        .and_then(serde_json::from_value)
        .unwrap_or_else(|_| version.clone());
    for field in &mut shaped.fields {
        field.id.clear();
        field.kind = named_kind(&field.kind, version, pool);
    }
    shaped.fields.sort_by(|a, b| a.name.cmp(&b.name));
    shaped.indexes = std::mem::take(&mut shaped.indexes)
        .into_iter()
        .map(|index| IndexDescription {
            id: 0,
            ..index.normalized()
        })
        .collect();
    shaped.indexes.sort_by(|a, b| a.name.cmp(&b.name));
    shaped
        .encrypted_indexes
        .sort_by(|a, b| a.field_name.cmp(&b.field_name));
    shaped
        .fulltext_indexes
        .sort_by(|a, b| a.field_name.cmp(&b.field_name));
    shaped
        .vector_embeddings
        .sort_by(|a, b| a.field_name.cmp(&b.field_name));
    shaped
        .chunked_fields
        .sort_by(|a, b| a.field_name.cmp(&b.field_name));
    shaped.version_id.clear();
    shaped.collection_id.clear();
    shaped.collection_set = None;
    shaped.previous_version = None;
    shaped.policy_cid = None;
    shaped.is_active = true;
    // Node-local storage choice, not part of what the collection defines.
    shaped.docid_bitmap = false;
    shaped.is_placeholder = false;
    shaped.root_id = 0;
    shaped
}

/// A relation kind as the name of the collection it points to.
fn named_kind(
    kind: &FieldKind,
    owner: &CollectionVersion,
    pool: &[CollectionVersion],
) -> FieldKind {
    match target_name(kind, owner, pool) {
        Some(name) => FieldKind::named(name, kind.is_array()),
        None => kind.clone(),
    }
}

/// The name of the collection a relation of `owner` points to.
pub(crate) fn target_name<V>(
    kind: &FieldKind,
    owner: &CollectionVersion,
    pool: &[V],
) -> Option<String>
where
    V: Borrow<CollectionVersion>,
{
    let mut pool = pool.iter().map(Borrow::borrow);
    match kind {
        FieldKind::Relation { collection_id, .. } => pool
            .find(|candidate: &&CollectionVersion| &candidate.collection_id == collection_id)
            .map(|target| target.name.clone()),
        FieldKind::SelfRef { relative_id, .. } if relative_id.is_empty() => {
            Some(owner.name.clone())
        }
        FieldKind::SelfRef { relative_id, .. } => owner.collection_set.as_ref().and_then(|set| {
            pool.find(|candidate: &&CollectionVersion| {
                candidate.collection_set.as_ref().is_some_and(|other| {
                    other.collection_set_id == set.collection_set_id
                        && other.relative_id.to_string() == *relative_id
                })
            })
            .map(|target| target.name.clone())
        }),
        FieldKind::Named { name, .. } => Some(name.clone()),
        _ => None,
    }
}

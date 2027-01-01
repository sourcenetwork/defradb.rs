//! Validators that only run during updates (not on initial creation).

use rapidhash::{HashMapExt, RapidHashMap};

use crate::{
    carried_fulltext, carried_index, definition_validation::existing_field_mutations,
    field_renames, CollectionVersion,
};

use super::DefinitionState;

/// Matches Go's validateCollectionNotAdded.
/// New collections cannot be added via patch.
pub(super) fn validate_collection_not_added(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        if col.is_placeholder {
            continue;
        }
        if !old_state.collections_by_id.contains_key(&col.version_id)
            && !old_state
                .active_by_collection_id
                .contains_key(&col.collection_id)
        {
            errs.push(format!(
                "adding collections via patch is not supported. Name: {}",
                col.name
            ));
        }
    }
    errs
}

/// Matches Go's validateCollectionNameNotMutated.
pub(super) fn validate_collection_name_not_mutated(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        if let Some(old_col) = old_state.collections_by_id.get(&new_col.version_id) {
            if old_col.is_placeholder {
                continue;
            }
            if new_col.name != old_col.name {
                errs.push(format!(
                    "collection name cannot be mutated. NewName: {}, OldName: {}",
                    new_col.name, old_col.name
                ));
            }
        }
    }
    errs
}

/// Matches Go's validateCollectionVersionIDNotMutated.
pub(super) fn validate_version_id_not_mutated(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        if let Some(old_col) = old_state
            .active_by_collection_id
            .get(&new_col.collection_id)
        {
            if old_col.version_id == new_col.version_id {
                continue;
            }
        }
    }
    for new_col in &new_state.collections {
        if let Some(old_col) = old_state.collections_by_id.get(&new_col.version_id) {
            if old_col.collection_id == new_col.collection_id
                && old_col.version_id != new_col.version_id
            {
                errs.push(format!(
                    "collection version ID cannot be mutated. CollectionID: {}",
                    new_col.collection_id
                ));
            }
        }
    }
    errs
}

/// Matches Go's validateCollectionIDNotMutated.
pub(super) fn validate_collection_id_not_mutated(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        if let Some(old_col) = old_state.collections_by_id.get(&new_col.version_id) {
            if new_col.collection_id != old_col.collection_id {
                errs.push(format!(
                    "collection ID cannot be mutated. CollectionVersionID: {}",
                    new_col.version_id
                ));
            }
        }
    }
    errs
}

/// Matches Go's validateIDNotEmpty.
pub(super) fn validate_id_not_empty(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        if col.collection_id.is_empty() {
            errs.push("collection ID cannot be empty".to_string());
        }
    }
    errs
}

/// Matches Go's validateIDUnique.
pub(super) fn validate_id_unique(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    let mut seen: RapidHashMap<&str, bool> = RapidHashMap::new();
    for col in &new_state.collections {
        if !col.version_id.is_empty() {
            if seen.contains_key(col.version_id.as_str()) {
                errs.push(format!("collection already exists. ID: {}", col.version_id));
            }
            seen.insert(&col.version_id, true);
        }
    }
    errs
}

/// Matches Go's validateSingleVersionActive.
pub(super) fn validate_single_version_active(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    let mut active_by_collection_id: RapidHashMap<&str, &CollectionVersion> = RapidHashMap::new();
    for col in &new_state.collections {
        if col.is_active {
            if let Some(existing) = active_by_collection_id.get(col.collection_id.as_str()) {
                if existing.version_id != col.version_id {
                    errs.push(format!(
                        "multiple versions of same collection cannot be active. Name: {}, Root: {}",
                        col.name, col.collection_id
                    ));
                }
            }
            active_by_collection_id.insert(&col.collection_id, col);
        }
    }
    errs
}

/// Matches Go's validateFieldNotMoved.
/// Fields cannot be reordered within the collection.
pub(super) fn validate_field_not_moved(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        let old_col = match old_state.collections_by_id.get(&new_col.version_id) {
            Some(c) => c,
            None => {
                match old_state
                    .active_by_collection_id
                    .get(&new_col.collection_id)
                {
                    Some(c) => c,
                    None => continue,
                }
            }
        };

        let old_indices: RapidHashMap<&str, usize> = old_col
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.as_str(), i))
            .collect();

        for (new_idx, new_field) in new_col.fields.iter().enumerate() {
            if let Some(&old_idx) = old_indices.get(new_field.name.as_str()) {
                if new_idx != old_idx {
                    errs.push(format!(
                        "moving fields is not currently supported. Name: {}, ProposedIndex: {}, ExistingIndex: {}",
                        new_field.name, new_idx, old_idx
                    ));
                }
            }
        }
    }
    errs
}

/// Refuses changes outside the supported field name, kind and CRDT path.
pub(super) fn validate_field_not_mutated(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        // A version the patch adds under a new ID is compared with its
        // collection's active version. It carries no lens, so the changes a
        // lens migration allows are refused there too.
        let (old_col, added) = match old_state.collections_by_id.get(&new_col.version_id) {
            Some(c) => (c, false),
            None => {
                match old_state
                    .active_by_collection_id
                    .get(&new_col.collection_id)
                {
                    Some(c) => (c, true),
                    None => continue,
                }
            }
        };

        errs.extend(
            existing_field_mutations(old_col, new_col)
                .into_iter()
                .filter_map(|mutation| match added {
                    true => Some(mutation.unsupported()),
                    false => mutation.refusal(),
                })
                .map(|refusal| refusal.to_string()),
        );
    }
    errs
}

/// Matches Go's validatePolicyNotModified.
pub(super) fn validate_policy_not_modified(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        let old_col = match old_state.collections_by_id.get(&new_col.version_id) {
            Some(c) => c,
            None => {
                match old_state
                    .active_by_collection_id
                    .get(&new_col.collection_id)
                {
                    Some(c) => c,
                    None => continue,
                }
            }
        };
        if old_col.is_placeholder {
            continue;
        }

        if new_col.policy != old_col.policy {
            let binds_existing = old_col.policy.is_none()
                && new_col.policy.is_some()
                && old_col.governance_root.is_some()
                && new_col.governance_root == old_col.governance_root;
            if !binds_existing {
                let message = if old_col.policy.is_none()
                    && new_col.governance_root.is_none()
                    && new_col
                        .policy
                        .as_ref()
                        .is_some_and(|policy| policy.validate().is_ok())
                {
                    "adding an access control policy to an existing collection requires @governed(root:)."
                } else {
                    "collection policy cannot be mutated."
                };
                errs.push(message.to_string());
            }
        }
    }
    errs
}

/// Matches Go's validateIndexesNotModified.
pub(super) fn validate_indexes_not_modified(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        let old_col = match old_state.collections_by_id.get(&new_col.version_id) {
            Some(c) => c,
            None => {
                match old_state
                    .active_by_collection_id
                    .get(&new_col.collection_id)
                {
                    Some(c) => c,
                    None => continue,
                }
            }
        };
        if old_col.is_placeholder {
            continue;
        }

        // An index over a renamed field follows the field to its new name, so
        // the old version's indexes compare once they are carried over the
        // same renames.
        let renames = field_renames(old_col, new_col);
        let carried: Vec<_> = old_col
            .indexes
            .iter()
            .map(|index| carried_index(index, &renames))
            .collect();
        if new_col.indexes != carried && !super::chunk_embedding_switch(old_col, new_col) {
            errs.push(format!(
                "collection indexes cannot be mutated. CollectionID: {}",
                new_col.version_id
            ));
        }

        // A chunk embedding switch can replace a vector index, never a BM25 index.
        let old = &old_col.fulltext_indexes;
        let new = &new_col.fulltext_indexes;
        let unchanged = if renames.is_empty() {
            old == new
        } else {
            old.len() == new.len()
                && old
                    .iter()
                    .zip(new)
                    .all(|(before, after)| carried_fulltext(before, &renames) == *after)
        };
        if !unchanged {
            errs.push(format!(
                "collection full-text indexes cannot be mutated. CollectionID: {}",
                new_col.version_id
            ));
        }
    }
    errs
}

/// Matches Go's validateEncryptedIndexesNotModified.
pub(super) fn validate_encrypted_indexes_not_modified(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        let old_col = match old_state.collections_by_id.get(&new_col.version_id) {
            Some(c) => c,
            None => {
                match old_state
                    .active_by_collection_id
                    .get(&new_col.collection_id)
                {
                    Some(c) => c,
                    None => continue,
                }
            }
        };
        if old_col.is_placeholder {
            continue;
        }

        if new_col.encrypted_indexes != old_col.encrypted_indexes {
            errs.push(format!(
                "collection encrypted indexes cannot be mutated. CollectionID: {}",
                new_col.version_id
            ));
        }
    }
    errs
}

/// Matches Go's validateSourcesNotRedefined.
/// Checks that PreviousVersion and Query sources are not added/removed/mutated.
pub(super) fn validate_sources_not_redefined(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        let old_col = match old_state.active_by_name.get(&new_col.name) {
            Some(c) => c,
            None => continue,
        };
        if old_col.is_placeholder {
            continue;
        }

        if old_col.version_id == new_col.version_id {
            let old_has_prev = old_col.previous_version.is_some();
            let new_has_prev = new_col.previous_version.is_some();
            if old_has_prev != new_has_prev {
                errs.push("collection sources cannot be added or removed.".to_string());
            }

            if let (Some(old_prev), Some(new_prev)) =
                (&old_col.previous_version, &new_col.previous_version)
            {
                if old_prev.source_collection_id != new_prev.source_collection_id {
                    errs.push(format!(
                        "collection source ID cannot be mutated. NewSourceID: {}, OldSourceID: {}",
                        new_prev.source_collection_id, old_prev.source_collection_id
                    ));
                }
            }
        }

        let old_has_query = old_col.query.is_some();
        let new_has_query = new_col.query.is_some();
        if old_has_query != new_has_query {
            errs.push("collection sources cannot be added or removed.".to_string());
        }
    }
    errs
}

/// Matches Go's validateCollectionSourceFromSameCollection.
/// The PreviousVersion source must point to a version belonging to the same root collection.
/// Skips collections with empty names (orphan placeholders), matching Go's behavior.
pub(super) fn validate_source_belongs_to_host(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        if col.name.is_empty() {
            continue;
        }
        if let Some(ref prev) = col.previous_version {
            if !prev.source_collection_id.is_empty() {
                if let Some(source_col) =
                    new_state.collections_by_id.get(&prev.source_collection_id)
                {
                    if source_col.collection_id != col.collection_id {
                        errs.push("collection source must belong to host collection.".to_string());
                    }
                }
            }
        }
    }
    errs
}

/// Matches Go's validateCollectionIsBranchableNotMutated.
pub(super) fn validate_branchable_not_mutated(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        let old_col = match old_state.collections_by_id.get(&new_col.version_id) {
            Some(c) => c,
            None => {
                match old_state
                    .active_by_collection_id
                    .get(&new_col.collection_id)
                {
                    Some(c) => c,
                    None => continue,
                }
            }
        };

        if new_col.is_branchable != old_col.is_branchable {
            errs.push(format!(
                "mutating IsBranchable is not supported. Collection: {}",
                new_col.name
            ));
        }
    }
    errs
}

/// Every version of one collection root agrees on `@docIDBitmap`.
///
/// The bitmap is keyed by the root's short ID, so a root keeps one for all its
/// versions or none. Activating a version that disagreed would change what an
/// unfiltered count means, and the open would rebuild or drop the root's bitmap
/// depending on which version it read.
pub(super) fn validate_docid_bitmap_consistent(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    let mut by_collection: RapidHashMap<&str, (&str, bool)> = RapidHashMap::new();
    for col in new_state
        .collections
        .iter()
        .filter(|col| !col.is_placeholder)
    {
        match by_collection.get(col.collection_id.as_str()) {
            Some((first_version, enabled)) if *enabled != col.docid_bitmap => errs.push(format!(
                "versions of one collection must agree on @docIDBitmap. Collection: {}, version {} and version {}",
                col.name, first_version, col.version_id
            )),
            Some(_) => {}
            None => {
                by_collection.insert(
                    col.collection_id.as_str(),
                    (col.version_id.as_str(), col.docid_bitmap),
                );
            }
        }
    }
    errs
}

/// `@dagless` is part of the collection ID, and stored documents have no
/// commits to give back.
pub(super) fn validate_dagless_not_mutated(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        let old_col = match old_state.collections_by_id.get(&new_col.version_id) {
            Some(c) => c,
            None => {
                match old_state
                    .active_by_collection_id
                    .get(&new_col.collection_id)
                {
                    Some(c) => c,
                    None => continue,
                }
            }
        };

        if new_col.is_dagless != old_col.is_dagless {
            errs.push(format!(
                "mutating IsDagless is not supported. Collection: {}",
                new_col.name
            ));
        }
    }
    errs
}

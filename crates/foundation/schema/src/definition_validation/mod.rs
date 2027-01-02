//! Go-compatible validation layer for collection version patches.
//!
//! This module mirrors Go DefraDB's `definition_validation.go`, running the same
//! set of validators after every patch to ensure old vs new state consistency.

mod chunk_validators;
mod field_mutation;
pub use chunk_validators::{
    chunk_embedding_settings_unchanged, chunk_embedding_switch, chunk_embedding_switch_forward,
    chunk_embedding_switch_settings,
};
mod global_validators;
mod helpers;
mod new_field_validators;
mod pieces_validators;
mod reserved_names;
mod update_validators;

use chunk_validators::*;
pub use field_mutation::{
    existing_field_mutations, ExistingFieldMutation, ExistingFieldMutationRefusal,
    FieldMutationProperty,
};
use global_validators::*;
use new_field_validators::*;
use pieces_validators::*;
pub use reserved_names::{
    is_reserved_collection_name, reserved_name_error, RESERVED_COLLECTION_NAMES,
};
use update_validators::*;

use crate::{CollectionVersion, FieldKind, KeptCollections};
use rapidhash::{HashMapExt, RapidHashMap};

/// Snapshot of all collection versions for validation.
pub struct DefinitionState {
    pub collections: Vec<CollectionVersion>,
    pub collections_by_id: RapidHashMap<String, CollectionVersion>,
    pub active_by_name: RapidHashMap<String, CollectionVersion>,
    pub active_by_collection_id: RapidHashMap<String, CollectionVersion>,
}

impl DefinitionState {
    pub fn new(collections: &[CollectionVersion]) -> Self {
        let mut by_id = RapidHashMap::new();
        let mut active_by_name = RapidHashMap::new();
        let mut active_by_collection_id = RapidHashMap::new();

        for col in collections {
            by_id.insert(col.version_id.clone(), col.clone());
            if col.is_active {
                active_by_name.insert(col.name.clone(), col.clone());
                active_by_collection_id.insert(col.collection_id.clone(), col.clone());
            }
        }

        Self {
            collections: collections.to_vec(),
            collections_by_id: by_id,
            active_by_name,
            active_by_collection_id,
        }
    }

    fn collection_for_kind<'a>(
        &'a self,
        host: &'a CollectionVersion,
        kind: &FieldKind,
    ) -> Option<&'a CollectionVersion> {
        match kind {
            FieldKind::Named { name, .. } => self
                .active_by_name
                .get(name)
                .or_else(|| self.collections.iter().find(|col| col.name == *name)),
            // An inactive collection is found by its collection ID too, as a
            // named kind finds one by its name: a version ID differs from it
            // once a collection is patched or carries a governed policy.
            FieldKind::Relation { collection_id, .. } => self
                .active_by_collection_id
                .get(collection_id)
                .or_else(|| self.collections_by_id.get(collection_id))
                .or_else(|| {
                    self.collections
                        .iter()
                        .find(|col| col.collection_id == *collection_id)
                }),
            FieldKind::SelfRef { relative_id, .. } if relative_id.is_empty() => Some(host),
            FieldKind::SelfRef { relative_id, .. } => {
                let host_set = host.collection_set.as_ref()?;
                self.collections.iter().find(|col| {
                    col.collection_set.as_ref().is_some_and(|set| {
                        set.collection_set_id == host_set.collection_set_id
                            && set.relative_id.to_string() == *relative_id
                    })
                })
            }
            _ => None,
        }
    }
}

type Validator = fn(new_state: &DefinitionState, old_state: &DefinitionState) -> Vec<String>;

/// Validators that only run during updates (not on initial creation).
const UPDATE_VALIDATORS: &[Validator] = &[
    validate_collection_not_added,
    validate_collection_name_not_mutated,
    validate_version_id_not_mutated,
    validate_collection_id_not_mutated,
    validate_id_not_empty,
    validate_id_unique,
    validate_single_version_active,
    validate_field_not_moved,
    validate_field_not_mutated,
    validate_new_relation_id_field_kind,
    validate_new_field_nillable,
    validate_new_field_kind_given,
    validate_new_field_named,
    validate_policy_not_modified,
    validate_indexes_not_modified,
    validate_encrypted_indexes_not_modified,
    validate_sources_not_redefined,
    validate_source_belongs_to_host,
    validate_branchable_not_mutated,
    validate_dagless_not_mutated,
    validate_chunks_not_modified,
    validate_pieces_not_modified,
    // A version a patch makes can add a `Blob`, and nothing in the SDL ran
    // for it, so the rules are checked on the new version itself too.
    validate_pieces,
];

/// Validators that run on both create and update.
const GLOBAL_VALIDATORS: &[Validator] = &[
    validate_collection_name_unique,
    validate_vector_index_metrics,
    validate_collection_name_reserved,
    validate_relation_points_to_valid_kind,
    validate_secondary_fields_pair_up,
    validate_single_side_primary,
    validate_self_references,
    validate_collection_name_not_empty,
    validate_type_supported,
    validate_type_and_kind_compatible,
    validate_field_not_duplicated,
    validate_relation_name_unique,
    validate_collection_materialized,
    validate_materialized_has_no_policy,
    validate_view_settings_on_views,
];

/// Validators that check embedding settings. A patch runs them on the whole
/// new state and again on the versions whose settings it writes, resolved
/// through this node's defaults, so a setting it breaks is always reported
/// while a collection only defaults since gone once completed stays patchable.
const EMBEDDING_VALIDATORS: &[Validator] = &[
    validate_embedding_and_kind_compatible,
    validate_embedding_fields_for_generation,
    validate_embedding_provider_and_model,
];

const RELATION_VALIDATORS: &[Validator] = &[
    validate_relation_points_to_valid_kind,
    validate_secondary_fields_pair_up,
    validate_single_side_primary,
    validate_self_references,
];

/// Validates embedding definitions on newly created collections.
///
/// Only runs validators that are safe before collection IDs and persisted metadata
/// are assigned.
pub fn validate_new_collections(new_collections: &[CollectionVersion]) -> crate::Result<()> {
    validate_new_collections_beside(new_collections, &KeptCollections::default())
}

/// Refuses new collections under built-in names. A concrete collection `kept`
/// holds is not new, whatever name it was created under.
fn reserved_name_errors(collections: &[CollectionVersion], kept: &KeptCollections) -> Vec<String> {
    collections
        .iter()
        .filter(|col| {
            col.is_active
                && !col.is_placeholder
                && col.collection_id != crate::ORPHAN_COLLECTION_ID
                && !col.name.is_empty()
                && is_reserved_collection_name(&col.name)
                && !kept.holds_concrete(&col.name)
        })
        .map(|col| reserved_name_error(&col.name))
        .collect()
}

/// [`validate_new_collections`] for an SDL that may keep some of the stored
/// collections `kept` names: the name of a concrete one and a vector index it
/// keeps as stored are not judged again, whatever rules they were created
/// under.
pub fn validate_new_collections_beside(
    new_collections: &[CollectionVersion],
    kept: &KeptCollections,
) -> crate::Result<()> {
    let new_state = DefinitionState::new(new_collections);
    let old_state = DefinitionState::new(&[]);

    let validators: &[Validator] = &[
        validate_embedding_and_kind_compatible,
        validate_embedding_fields_for_generation,
        validate_embedding_provider_and_model,
        validate_relation_name_unique,
        validate_chunk_settings,
        validate_pieces,
    ];

    let mut errors = reserved_name_errors(new_collections, kept);
    errors.extend(vector_index_errors(&new_state, &old_state, kept));
    for validator in validators {
        errors.extend(validator(&new_state, &old_state));
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n").into())
    }
}

/// Refuses vector indexes whose settings cannot be created: the check
/// [`validate_new_collections`] runs on a new collection, for a path that does
/// not run the rest of them, such as a view's.
pub fn validate_new_vector_indexes(new_collections: &[CollectionVersion]) -> crate::Result<()> {
    let new_state = DefinitionState::new(new_collections);
    let errors = validate_vector_index_metrics(&new_state, &DefinitionState::new(&[]));
    match errors.is_empty() {
        true => Ok(()),
        false => Err(errors.join("\n").into()),
    }
}

/// Refuses `@chunk` in a view, so a view adder can fail before its other checks.
pub fn validate_no_chunk_in_view(collections: &[CollectionVersion]) -> crate::Result<()> {
    let errors = chunks_in_views(collections);
    match errors.is_empty() {
        true => Ok(()),
        false => Err(errors.join("\n").into()),
    }
}

/// Validates new collections against persisted definitions, and their views for `@chunk`.
pub fn validate_new_collections_with_existing(
    new_collections: &[CollectionVersion],
    existing_collections: &[CollectionVersion],
) -> crate::Result<()> {
    let collections = new_collections
        .iter()
        .chain(existing_collections)
        .cloned()
        .collect::<Vec<_>>();
    let new_state = DefinitionState::new(&collections);
    let old_state = DefinitionState::new(existing_collections);

    let mut errors = reserved_name_errors(new_collections, &KeptCollections::default());
    errors.extend(chunks_in_views(new_collections));
    for validator in RELATION_VALIDATORS {
        errors.extend(validator(&new_state, &old_state));
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n").into())
    }
}

/// Refuses a change to what a collection stores that resolving its embedding
/// settings would hide: a generated chunk collection's stored embeddings
/// cannot change, even to a value its defaults would resolve to the same.
pub fn validate_stored_embedding_changes(
    old_collections: &[CollectionVersion],
    new_collections: &[CollectionVersion],
) -> crate::Result<()> {
    let old_state = DefinitionState::new(old_collections);
    let new_state = DefinitionState::new(new_collections);
    let errors = validate_chunks_not_modified(&new_state, &old_state);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n").into())
    }
}

/// A patch's validators.
///
/// Every check runs over the whole new state, so a patch that breaks a field
/// an embedding names is caught. The embedding checks, which each read one
/// version, do not report a message that version already carried when the
/// patch leaves its settings alone: one such message is dropped for each the
/// same version held in the old state, so a version this node's defaults no
/// longer complete stays patchable field by field after a restart without
/// them, while a patch that removes a field an embedding names still reports
/// it. A message never cancels across versions, so a version the patch
/// removes excuses nothing. A version whose settings the patch writes
/// (`written_old`) suppresses nothing: what it breaks is always reported, and
/// so is a field one of its embeddings names.
pub fn validate_patch_changes(
    old_collections: &[CollectionVersion],
    new_collections: &[CollectionVersion],
    written_old: &[CollectionVersion],
) -> crate::Result<()> {
    let old_state = DefinitionState::new(old_collections);
    let new_state = DefinitionState::new(new_collections);

    let mut errors = Vec::new();
    for validator in UPDATE_VALIDATORS {
        errors.extend(validator(&new_state, &old_state));
    }
    for validator in GLOBAL_VALIDATORS {
        errors.extend(validator(&new_state, &old_state));
    }

    let carried_by = |version: &CollectionVersion| -> Option<&CollectionVersion> {
        if written_old
            .iter()
            .any(|written| written.version_id == version.version_id)
        {
            return None;
        }
        old_collections
            .iter()
            .find(|old| old.version_id == version.version_id)
    };
    for validator in EMBEDDING_VALIDATORS {
        for version in new_collections {
            let state = DefinitionState::new(std::slice::from_ref(version));
            let mut carried = carried_by(version)
                .map(|old| {
                    let old_state = DefinitionState::new(std::slice::from_ref(old));
                    validator(&old_state, &old_state)
                })
                .unwrap_or_default();
            for message in validator(&state, &state) {
                match carried.iter().position(|held| *held == message) {
                    Some(index) => {
                        carried.remove(index);
                    }
                    None => errors.push(message),
                }
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n").into())
    }
}

/// Run all validators comparing old and new collection states.
///
/// Returns Ok(()) if all validators pass, or an error with all validation
/// messages joined by newlines (matching Go's errors.Join behavior).
pub fn validate_collection_changes(
    old_collections: &[CollectionVersion],
    new_collections: &[CollectionVersion],
) -> crate::Result<()> {
    let old_state = DefinitionState::new(old_collections);
    let new_state = DefinitionState::new(new_collections);

    let mut errors = Vec::new();
    for validator in UPDATE_VALIDATORS {
        errors.extend(validator(&new_state, &old_state));
    }
    for validator in GLOBAL_VALIDATORS {
        errors.extend(validator(&new_state, &old_state));
    }
    for validator in EMBEDDING_VALIDATORS {
        errors.extend(validator(&new_state, &old_state));
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n").into())
    }
}

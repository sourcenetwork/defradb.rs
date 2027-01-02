//! Validators that run on both create and update.

use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use super::helpers::*;
use super::DefinitionState;
use crate::{
    CollectionVersion, FieldKind, IndexDescription, KeptCollections, ScalarKind,
    ORPHAN_COLLECTION_ID,
};

fn format_relation_kind(kind: &FieldKind) -> String {
    let (name, is_array) = match kind {
        FieldKind::Named { name, is_array } => (name.clone(), *is_array),
        FieldKind::Relation {
            collection_id,
            is_array,
        } => (collection_id.clone(), *is_array),
        FieldKind::SelfRef {
            relative_id,
            is_array,
        } => {
            let name = if relative_id.is_empty() {
                "Self".to_string()
            } else {
                format!("Self-{relative_id}")
            };
            (name, *is_array)
        }
        _ => return format_field_kind(kind),
    };

    if is_array {
        format!("[{name}]")
    } else {
        name
    }
}

/// Matches Go's validateRelationPointsToValidKind.
pub(super) fn validate_relation_points_to_valid_kind(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for collection in &new_state.collections {
        for field in collection.relation_fields() {
            if new_state
                .collection_for_kind(collection, &field.kind)
                .is_some()
            {
                continue;
            }

            if let Some(removed) = old_state.collection_for_kind(collection, &field.kind) {
                errs.push(format!(
                    "cannot remove a collection while another field references it. Removed: {}, ReferencedBy: {}, Field: {}",
                    removed.name, collection.name, field.name
                ));
            } else {
                errs.push(format!(
                    "no type found for given name. Field: {}, Kind: {}",
                    field.name,
                    format_relation_kind(&field.kind)
                ));
            }
        }
    }
    errs
}

/// Matches Go's validateSecondaryFieldsPairUp.
pub(super) fn validate_secondary_fields_pair_up(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for collection in &new_state.collections {
        if collection.query.is_some() {
            continue;
        }

        for field in collection
            .relation_fields()
            .filter(|field| !field.is_primary)
        {
            let Some(relation_name) = field.relation_name.as_deref() else {
                continue;
            };
            let Some(target) = new_state.collection_for_kind(collection, &field.kind) else {
                continue;
            };
            if target.is_embedded_only {
                continue;
            }

            let paired = target
                .field_by_relation(relation_name, &collection.name, &field.name)
                .is_some_and(|other| other.is_primary);
            if !paired {
                errs.push(format!(
                    "relation missing field. Object: {}, RelationName: {}",
                    target.name, relation_name
                ));
            }
        }
    }
    errs
}

/// Matches Go's validateSingleSidePrimary.
pub(super) fn validate_single_side_primary(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for collection in &new_state.collections {
        for field in collection
            .relation_fields()
            .filter(|field| field.is_primary)
        {
            let Some(relation_name) = field.relation_name.as_deref() else {
                continue;
            };
            let Some(target) = new_state.collection_for_kind(collection, &field.kind) else {
                continue;
            };
            if target
                .field_by_relation(relation_name, &collection.name, &field.name)
                .is_some_and(|other| other.is_primary)
            {
                errs.push("relation can only have a single field set as primary".to_string());
            }
        }
    }
    errs
}

/// Matches Go's validateSelfReferences.
pub(super) fn validate_self_references(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for collection in &new_state.collections {
        for field in collection.relation_fields() {
            if matches!(field.kind, FieldKind::SelfRef { .. }) {
                continue;
            }
            let Some(target) = new_state.collection_for_kind(collection, &field.kind) else {
                continue;
            };
            if target.collection_id == collection.collection_id
                || target.collection_id == collection.version_id
            {
                errs.push(format!(
                    "must specify 'Self' kind for self referencing relations. Field: {}",
                    field.name
                ));
            }
        }
    }
    errs
}

/// Refuses a collection that becomes active under a built-in GraphQL type's
/// name through a patch (a placeholder made concrete, renamed or not). A
/// concrete collection already active under that name before the patch is
/// left alone, so a store holding one from before this check still takes
/// patches.
pub(super) fn validate_collection_name_reserved(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    new_state
        .active_by_name
        .values()
        .filter(|col| !col.is_placeholder && col.collection_id != ORPHAN_COLLECTION_ID)
        .filter(|col| {
            !old_state
                .active_by_name
                .get(&col.name)
                .is_some_and(|old| !old.is_placeholder && old.collection_id == col.collection_id)
        })
        .filter(|col| crate::definition_validation::is_reserved_collection_name(&col.name))
        .map(|col| crate::definition_validation::reserved_name_error(&col.name))
        .collect()
}

/// Matches Go's validateCollectionNameUnique.
pub(super) fn validate_collection_name_unique(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    let mut seen: RapidHashSet<&str> = RapidHashSet::new();
    for col in &new_state.collections {
        if !col.is_active || col.name.is_empty() {
            continue;
        }
        if seen.contains(col.name.as_str()) {
            errs.push(format!("collection already exists. Name: {}", col.name));
        }
        seen.insert(&col.name);
    }
    errs
}

/// Matches Go's validateCollectionNameNotEmpty.
pub(super) fn validate_collection_name_not_empty(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        if col.collection_id == ORPHAN_COLLECTION_ID || col.is_placeholder {
            continue;
        }
        if col.name.is_empty() {
            errs.push("collection name can't be empty".to_string());
        }
    }
    errs
}

/// Matches Go's validateTypeSupported.
/// CRDT types must be valid (not arbitrary integers).
pub(super) fn validate_type_supported(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        for field in &col.fields {
            if !is_crdt_type_supported(field.crdt_type) {
                errs.push(format!(
                    "CRDT type not supported. Name: {}, CRDTType: {}",
                    field.name,
                    format_crdt_type(field.crdt_type)
                ));
            }
        }
    }
    errs
}

/// Matches Go's validateTypeAndKindCompatible.
pub(super) fn validate_type_and_kind_compatible(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        for field in &col.fields {
            if !field.crdt_type.is_compatible_with(&field.kind) {
                errs.push(format!(
                    "CRDT type {} can't be assigned to field kind {}",
                    format_crdt_type(field.crdt_type),
                    format_field_kind(&field.kind)
                ));
            }
        }
    }
    errs
}

/// Matches Go's validateFieldNotDuplicated.
pub(super) fn validate_field_not_duplicated(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        let mut seen = RapidHashSet::new();
        for field in &col.fields {
            if !seen.insert(&field.name) {
                errs.push(format!("duplicate field. Name: {}", field.name));
            }
        }
    }
    errs
}

/// Matches Go's validateRelationNameUnique.
pub(super) fn validate_relation_name_unique(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        let mut relation_fields: RapidHashMap<&str, Vec<(&str, bool)>> = RapidHashMap::new();

        for field in &col.fields {
            let Some(relation_name) = field.relation_name.as_deref() else {
                continue;
            };

            if matches!(field.kind, FieldKind::Scalar(ScalarKind::DocID)) {
                continue;
            }

            relation_fields
                .entry(relation_name)
                .or_default()
                .push((field.name.as_str(), field.is_primary));
        }

        for (relation_name, fields) in relation_fields {
            if fields.len() <= 1 {
                continue;
            }

            let primary_count = fields.iter().filter(|(_, is_primary)| *is_primary).count();
            if primary_count == 1 && fields.len() == 2 {
                continue;
            }

            errs.push(format!(
                "relation name is not unique within collection. Field: {}, RelationName: {}",
                fields[0].0, relation_name
            ));
        }
    }
    errs
}

/// Matches Go's validateCollectionMaterialized.
///
/// Go only rejects `IsMaterialized` false on regular collections (no query
/// source), as `ViewStorage` `OnDemand` is refused here. Views (collections
/// with a query source) can be stored `OnDemand`.
pub(super) fn validate_collection_materialized(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        if !col.view_storage.is_stored() && !col.holds_view_settings() {
            errs.push(format!(
                "non-materialized collections are not supported. Collection: {}",
                col.name
            ));
        }
    }
    errs
}

/// Matches Go's validateMaterializedHasNoPolicy.
pub(super) fn validate_materialized_has_no_policy(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        if col.view_storage.is_stored() && col.query.is_some() && col.policy.is_some() {
            errs.push(format!(
                "materialized views do not support ACP. Collection: {}",
                col.name
            ));
        }
    }
    errs
}

/// Matches Go's validateEmbeddingAndKindCompatible.
pub(super) fn validate_embedding_and_kind_compatible(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        for embedding in &col.vector_embeddings {
            if embedding.field_name.is_empty() {
                errs.push("embedding FieldName cannot be empty".to_string());
                continue;
            }

            let field = col.fields.iter().find(|f| f.name == embedding.field_name);
            match field {
                None => {
                    errs.push(format!(
                        "the given field does not exist. Vector field: {}",
                        embedding.field_name
                    ));
                }
                Some(f) => {
                    if !is_valid_embedding_kind(&f.kind) {
                        errs.push(format!(
                            "invalid type for vector embedding. Actual: {}",
                            format_field_kind(&f.kind)
                        ));
                    }
                }
            }
        }
    }
    errs
}

/// A vector index must declare its dimensions and be built with a metric its
/// algorithm can rank by.
///
/// Without this the definition is accepted and the failure surfaces on the
/// first document write, as an index-manager construction error naming an
/// engine the schema author never mentioned.
///
/// A field may carry several vector indexes, including several with the same
/// metric: this used to be refused because the planner took the first vector
/// index it found on a field, so two metrics there would make the ranking
/// depend on index order rather than on the query. A query can now name the
/// metric it means (sourcenetwork/defradb#5072), which is what unblocks this.
pub(super) fn validate_vector_index_metrics(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    vector_index_errors(new_state, old_state, &KeptCollections::default())
}

/// [`validate_vector_index_metrics`] that also leaves alone an index of
/// `kept`: a stored one the SDL being added keeps rather than creates, which
/// an add has no old state to say.
pub(super) fn vector_index_errors(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
    kept: &KeptCollections,
) -> Vec<String> {
    // An index a collection already had is not judged again: the rules it was
    // created under may have been looser, and a change that leaves it alone
    // must not fail for it.
    let existing = |col: &CollectionVersion, index: &IndexDescription| {
        old_state.collections.iter().any(|old| {
            old.collection_id == col.collection_id
                && old
                    .indexes
                    .iter()
                    .any(|prior| prior.name == index.name && prior.vector() == index.vector())
        }) || index
            .vector()
            .is_some_and(|vector| kept.keeps_vector_index(&col.name, &index.name, vector))
    };
    new_state
        .collections
        .iter()
        .flat_map(|col| col.indexes.iter().map(move |index| (col, index)))
        .filter(|(col, index)| !existing(col, index))
        .filter_map(|(_, index)| {
            let vector = index.vector()?;
            let mut errs = vector.creation_errors(&index.name);
            // Declaring an index is the one moment a browser can still say no.
            errs.extend(vector.browser_creation_errors(&index.name));
            Some(errs)
        })
        .flatten()
        .collect()
}

/// Matches Go's validateEmbeddingFieldsForGeneration.
pub(super) fn validate_embedding_fields_for_generation(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        let embedding_field_names: RapidHashSet<&str> = col
            .vector_embeddings
            .iter()
            .map(|e| e.field_name.as_str())
            .collect();

        for embedding in &col.vector_embeddings {
            if embedding.fields.is_empty() {
                errs.push("embedding Fields cannot be empty".to_string());
                continue;
            }

            for field_name in &embedding.fields {
                let is_self_ref = field_name == &embedding.field_name;
                let is_other_embedding_ref =
                    !is_self_ref && embedding_field_names.contains(field_name.as_str());

                if is_self_ref {
                    errs.push(format!(
                        "embedding fields cannot refer to self or another embedding field. Field: {}",
                        field_name
                    ));
                    continue;
                }

                if is_other_embedding_ref {
                    errs.push(format!(
                        "embedding fields cannot refer to self or another embedding field. Field: {}",
                        field_name
                    ));
                }

                let field = col.fields.iter().find(|f| f.name == *field_name);
                match field {
                    None => {
                        if !is_other_embedding_ref {
                            errs.push(format!(
                                "the given field does not exist. Embedding generation field: {}",
                                field_name
                            ));
                        }
                    }
                    Some(f) => {
                        // A function field stores nothing, so an embedding
                        // generated from it would embed an empty value.
                        if f.function.is_some() {
                            errs.push(format!(
                                "embedding fields cannot refer to a function field. Field: {}",
                                field_name
                            ));
                        } else if !is_valid_embedding_generation_kind(&f.kind) {
                            errs.push(format!(
                                "invalid field type for vector embedding generation. Actual: {}",
                                format_field_kind(&f.kind)
                            ));
                        }
                    }
                }
            }
        }
    }
    errs
}

/// Supported embedding providers (matches Go's supportedEmbeddingProviders).
const SUPPORTED_PROVIDERS: &[&str] = &["ollama", "openai"];

/// Validates embedding provider and model fields.
/// Matches Go's validateEmbeddingProviderAndModel.
pub(super) fn validate_embedding_provider_and_model(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in &new_state.collections {
        for embedding in &col.vector_embeddings {
            if embedding.provider.is_empty() {
                errs.push("embedding Provider cannot be empty".to_string());
            }
            if !SUPPORTED_PROVIDERS.contains(&embedding.provider.as_str()) {
                errs.push(format!(
                    "unknown embedding provider. Provider: {}",
                    embedding.provider
                ));
            }
            if embedding.model.is_empty() {
                errs.push("embedding Model cannot be empty".to_string());
            }
            if embedding.max_tokens == Some(0) {
                errs.push("embedding MaxTokens must be at least 1".to_string());
            }
        }
    }
    errs
}

use crate::ViewSetting;

/// Refuses a view setting on a collection that is not a view, other than its
/// default: `ViewStorage` `OnDemand` is refused by
/// `validate_collection_materialized`, as Go refuses `IsMaterialized` false.
pub(super) fn validate_view_settings_on_views(
    new_state: &DefinitionState,
    _old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for col in new_state
        .collections
        .iter()
        .filter(|col| !col.holds_view_settings())
    {
        let misplaced = [
            (
                crate::ViewStorage::FIELD,
                col.view_storage == crate::ViewStorage::Dagless,
            ),
            (
                crate::ViewHeadMerge::FIELD,
                col.view_head_merge != crate::ViewHeadMerge::default(),
            ),
            (
                crate::ViewSourceRetention::FIELD,
                col.view_source_retention != crate::ViewSourceRetention::default(),
            ),
        ];
        for (field, _) in misplaced.iter().filter(|(_, set)| *set) {
            errs.push(format!(
                "{field} is only allowed on a view. Collection: {}",
                col.name
            ));
        }
    }
    errs
}

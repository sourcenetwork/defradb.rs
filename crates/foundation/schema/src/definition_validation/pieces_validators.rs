//! Validators for `@pieces` settings on `Blob` fields.

use super::DefinitionState;
use crate::{ensure_piece_settings_kept, CollectionVersion};

fn previous<'a>(
    old_state: &'a DefinitionState,
    new_col: &CollectionVersion,
) -> Option<&'a CollectionVersion> {
    old_state
        .collections_by_id
        .get(&new_col.version_id)
        .or_else(|| {
            old_state
                .active_by_collection_id
                .get(&new_col.collection_id)
        })
        .filter(|old| !old.is_placeholder)
}

/// Existing pieces were cut with their field's settings, so a later version
/// cannot change them.
pub(super) fn validate_pieces_not_modified(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    let mut errs = Vec::new();
    for new_col in &new_state.collections {
        let Some(old_col) = previous(old_state, new_col) else {
            continue;
        };
        if let Err(error) = ensure_piece_settings_kept(old_col, new_col) {
            errs.push(error.to_string());
        }
    }
    errs
}

/// Every field a version adds or changes follows the `@pieces` rules the SDL
/// enforces, however that version was built. A field a stored version already
/// holds with the same settings is left alone: a `Blob` an older node stored
/// without settings is valid data, and it must not hold up a patch to anything
/// else.
pub(super) fn validate_pieces(
    new_state: &DefinitionState,
    old_state: &DefinitionState,
) -> Vec<String> {
    new_state
        .collections
        .iter()
        .flat_map(|new_col| {
            crate::piece_fields_to_check(previous(old_state, new_col), new_col)
                .into_iter()
                .flat_map(|field| crate::field_piece_settings_errors(&new_col.name, field))
        })
        .map(|error| error.to_string())
        .collect()
}

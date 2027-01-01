//! Holds a peer's definition blocks to the `@pieces` rules a local schema follows.

use super::*;
use schema::SchemaError;

/// The `@pieces` rule `version` breaks. A first version follows the rules the
/// SDL enforces; a patch also keeps the settings of the version it supersedes,
/// since the pieces already cut were cut with them. The size rules run on the
/// fields the patch adds or changes, so a `Blob` the superseded version stored
/// without settings and the patch leaves alone does not refuse the block.
pub(super) fn piece_settings_error(
    previous: Option<&CollectionVersion>,
    version: &CollectionVersion,
) -> Option<SchemaError> {
    let unstated = schema::piece_fields_to_check(previous, version)
        .into_iter()
        .flat_map(|field| schema::field_piece_settings_errors(&version.name, field))
        .next()
        .map(Into::into);
    match previous {
        Some(previous) => schema::ensure_piece_settings_kept(previous, version)
            .err()
            .or(unstated),
        None => unstated,
    }
}

/// Rejects the block, so the receiver quarantines it and no version of it is stored.
pub(super) fn reject_piece_settings(
    version: &CollectionVersion,
    error: &SchemaError,
) -> MergeOutcome {
    tracing::warn!(
        collection_name = %version.name,
        version_id = %version.version_id,
        %error,
        "Synced collection definition rejected: its @pieces settings break the schema rules"
    );
    MergeOutcome::rejected(error.to_string())
}

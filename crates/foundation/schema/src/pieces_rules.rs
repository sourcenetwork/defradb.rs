//! Rules a `Blob` field's `@pieces` settings follow, whether they were parsed
//! here or learned from a peer's definition block.

use thiserror::Error;

use crate::{
    CollectionVersion, FieldDescription, FieldKind, PieceSettings, ScalarKind,
    DEFAULT_PIECE_CUTTER, DEFAULT_PIECE_CUTTER_VERSION,
};

/// The smallest piece a `Blob` field may cut, in KiB.
pub const MIN_PIECE_KIB: u32 = 4;
/// The largest piece a `Blob` field may cut, in KiB.
pub const MAX_PIECE_KIB: u32 = 4096;

/// A `@pieces` setting no schema could have declared, or one a later version changed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum PieceSettingsError {
    #[error("@pieces is only allowed on a Blob field. Field: {field}")]
    NotBlob { field: String },

    #[error("@pieces is required on a Blob field. Field: {field}")]
    Missing { field: String },

    #[error(
        "@pieces sizes must be min <= avg <= max, got {min_kib}, {avg_kib}, {max_kib}. Field: {field}"
    )]
    OutOfOrder {
        field: String,
        min_kib: u32,
        avg_kib: u32,
        max_kib: u32,
    },

    #[error("@pieces min must be at least {MIN_PIECE_KIB} KiB, got {min_kib}. Field: {field}")]
    MinTooSmall { field: String, min_kib: u32 },

    #[error("@pieces max must be at most {MAX_PIECE_KIB} KiB, got {max_kib}. Field: {field}")]
    MaxTooLarge { field: String, max_kib: u32 },

    #[error(
        "@pieces cutter must be {DEFAULT_PIECE_CUTTER} version {DEFAULT_PIECE_CUTTER_VERSION}, got {cutter} version {version}. Field: {field}"
    )]
    UnknownCutter {
        field: String,
        cutter: String,
        version: u32,
    },

    #[error("piece settings cannot change between versions. Collection: {collection}, Version: {version_id}, Changed: the @pieces sizes")]
    Changed {
        collection: String,
        version_id: String,
    },
}

/// The `@pieces` rules `settings` breaks on `field`, written `Type.field`.
pub fn piece_settings_errors(field: &str, settings: &PieceSettings) -> Vec<PieceSettingsError> {
    let mut errors = Vec::new();
    // Only one cutter exists here, so settings naming another one could never
    // cut a value: no schema states them, and a peer's block cannot either.
    if settings.cutter != DEFAULT_PIECE_CUTTER || settings.version != DEFAULT_PIECE_CUTTER_VERSION {
        errors.push(PieceSettingsError::UnknownCutter {
            field: field.to_string(),
            cutter: settings.cutter.clone(),
            version: settings.version,
        });
    }
    if settings.min_kib < MIN_PIECE_KIB {
        errors.push(PieceSettingsError::MinTooSmall {
            field: field.to_string(),
            min_kib: settings.min_kib,
        });
    }
    if settings.max_kib > MAX_PIECE_KIB {
        errors.push(PieceSettingsError::MaxTooLarge {
            field: field.to_string(),
            max_kib: settings.max_kib,
        });
    }
    if settings.min_kib > settings.avg_kib || settings.avg_kib > settings.max_kib {
        errors.push(PieceSettingsError::OutOfOrder {
            field: field.to_string(),
            min_kib: settings.min_kib,
            avg_kib: settings.avg_kib,
            max_kib: settings.max_kib,
        });
    }
    errors
}

/// Refuses `settings` unless they follow the `@pieces` rules on `field`.
pub fn ensure_piece_settings(field: &str, settings: &PieceSettings) -> crate::Result<()> {
    match piece_settings_errors(field, settings).first() {
        Some(error) => Err(crate::SchemaError::PieceSettings(Box::new(error.clone()))),
        None => Ok(()),
    }
}

/// The `@pieces` rules `field` breaks in the collection named `version_name`.
pub fn field_piece_settings_errors(
    version_name: &str,
    field: &FieldDescription,
) -> Vec<PieceSettingsError> {
    let owner = format!("{version_name}.{}", field.name);
    match (&field.pieces, is_blob_field(&field.kind)) {
        (Some(settings), true) => piece_settings_errors(&owner, settings),
        (Some(_), false) => vec![PieceSettingsError::NotBlob { field: owner }],
        (None, true) => vec![PieceSettingsError::Missing { field: owner }],
        (None, false) => Vec::new(),
    }
}

/// The `@pieces` rules a collection's first version breaks. The SDL never
/// produces these, so they come from a hand-built definition or a peer's block.
pub fn collection_piece_settings_errors(version: &CollectionVersion) -> Vec<PieceSettingsError> {
    version
        .fields
        .iter()
        .flat_map(|field| field_piece_settings_errors(&version.name, field))
        .collect()
}

/// The fields of `next` whose `@pieces` settings the rules still have to hold:
/// the ones `previous` does not hold, the ones whose settings changed, and the
/// ones whose kind changed (a `String` that becomes a `Blob` gains the `@pieces`
/// rules, and a `Blob` that becomes a `String` loses the right to carry them).
/// A field that is unchanged is left alone, so it does not hold up a patch to
/// anything else. Matching rule: two fields are the same when both carry the
/// same non-empty ID, and by name only when neither carries an ID.
pub fn piece_fields_to_check<'a>(
    previous: Option<&CollectionVersion>,
    next: &'a CollectionVersion,
) -> Vec<&'a FieldDescription> {
    let Some(previous) = previous else {
        return next.fields.iter().collect();
    };
    next.fields
        .iter()
        .filter(|field| {
            let held = if field.id.is_empty() {
                previous
                    .field_by_name(&field.name)
                    .filter(|held| held.id.is_empty())
            } else {
                previous.field_by_id(&field.id)
            };
            held.is_none_or(|held| held.pieces != field.pieces || held.kind != field.kind)
        })
        .collect()
}

/// Refuses `next` unless it keeps the `@pieces` settings `previous` gave each
/// field, because existing pieces were cut with them. A field that gains them
/// is refused too: they are part of its identity, so keeping its ID while
/// changing them would leave the block disagreeing with its own CID.
///
/// Matching rule: two fields are the same when both carry the same non-empty
/// ID, and by name only when neither carries an ID.
pub fn ensure_piece_settings_kept(
    previous: &CollectionVersion,
    next: &CollectionVersion,
) -> crate::Result<()> {
    for old in &previous.fields {
        // A field that keeps its ID and changes its name is still that field;
        // the name only matches when neither field states an ID.
        let found = if old.id.is_empty() {
            next.field_by_name(&old.name)
                .filter(|field| field.id.is_empty())
        } else {
            next.field_by_id(&old.id)
        };
        let Some(field) = found else {
            continue;
        };
        if field.pieces != old.pieces {
            return Err(crate::SchemaError::PieceSettings(Box::new(
                PieceSettingsError::Changed {
                    collection: next.name.clone(),
                    version_id: next.version_id.clone(),
                },
            )));
        }
    }
    Ok(())
}

/// Whether `field` holds a `Blob`'s bytes, and so may carry `@pieces`.
pub fn is_blob_field(field: &FieldKind) -> bool {
    matches!(
        field.as_scalar(),
        Some(ScalarKind::Blob | ScalarKind::NillableBlob)
    )
}

//! Rules a version's `@chunk` settings follow, whether it was parsed here or
//! learned from a peer's definition block.

use std::fmt;

use defra_core::{DEFAULT_CUTTER, DEFAULT_SPLITTER_VERSION, DEFAULT_STORE};
use rapidhash::{HashSetExt, RapidHashSet};
use thiserror::Error;

use crate::{
    chunk_collection_name, CType, ChunkedField, CollectionVersion, FieldKind, CHUNK_HASH_FIELD,
    CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_FIELD, CHUNK_SOURCE_ID_FIELD, CHUNK_TEXT_FIELD,
};

/// Smaller chunks carry too little text to embed or rank well.
pub const MIN_CHUNK_MAX_CHARS: u32 = 64;

/// The fields a chunk collection's parent writes into every chunk.
const GENERATED_CHUNK_FIELDS: [&str; 5] = [
    CHUNK_SOURCE_FIELD,
    CHUNK_SOURCE_ID_FIELD,
    CHUNK_TEXT_FIELD,
    CHUNK_HASH_FIELD,
    CHUNK_SOURCE_CID_FIELD,
];

/// A `@chunk` setting no schema could have declared, or one a later version changed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ChunkSettingsError {
    #[error(
        "@chunk maxChars must be at least {MIN_CHUNK_MAX_CHARS}, got {max_chars}. Field: {field}"
    )]
    MaxCharsTooSmall { field: String, max_chars: u32 },

    #[error("@chunk is set twice. Field: {field}")]
    DuplicateField { field: String },

    #[error("@chunk is only allowed on a String field with the LWW or Text CRDT. Field: {field}")]
    NotChunkable { field: String },

    #[error("@chunk is not allowed in a view. Field: {field}")]
    InView { field: String },

    #[error("{collection} names {parent}.{parent_field} as its parent, whose chunk collection is {expected}")]
    WrongChunkCollection {
        collection: String,
        parent: String,
        parent_field: String,
        expected: String,
    },

    #[error("a chunk collection cannot have @chunk fields of its own. Collection: {collection}")]
    ChunksOfChunks { collection: String },

    #[error("chunk collection {collection} lacks its generated field {field}")]
    MissingGeneratedField {
        collection: String,
        field: &'static str,
    },

    #[error("{collection} names {parent}.{parent_field} as its parent, which has no @chunk")]
    ParentNotChunked {
        collection: String,
        parent: String,
        parent_field: String,
    },

    #[error("chunk settings cannot change between versions. Collection: {collection}, Version: {version_id}, Changed: {changed}")]
    Changed {
        collection: String,
        version_id: String,
        changed: ChunkSettingsChange,
    },
}

/// Which part of the `@chunk` settings two versions disagree on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkSettingsChange {
    /// The parent's `@chunk` fields or their `maxChars` and `overlap`.
    ChunkedFields,
    /// The splitting rules of a `@chunk` field.
    SplitterVersion,
    /// The cutter a `@chunk` field's rules belong to.
    Cutter,
    /// Where a `@chunk` field keeps its chunks.
    Store,
    /// The parent field a chunk collection is made from.
    ChunkOf,
    /// The name of a parent or a chunk collection.
    Name,
}

impl fmt::Display for ChunkSettingsChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ChunkedFields => "the @chunk fields",
            Self::SplitterVersion => "the @chunk splitter version",
            Self::Cutter => "the @chunk cutter",
            Self::Store => "the @chunk store",
            Self::ChunkOf => "the chunk parent",
            Self::Name => "the collection name",
        })
    }
}

/// Refuses a `maxChars` below [`MIN_CHUNK_MAX_CHARS`]. `field` is written `Type.field`.
pub fn ensure_chunk_max_chars(field: &str, max_chars: u32) -> crate::Result<()> {
    validate_chunk_max_chars(field, max_chars).map_err(Into::into)
}

fn validate_chunk_max_chars(field: &str, max_chars: u32) -> Result<(), ChunkSettingsError> {
    if max_chars < MIN_CHUNK_MAX_CHARS {
        return Err(ChunkSettingsError::MaxCharsTooSmall {
            field: field.to_string(),
            max_chars,
        });
    }
    Ok(())
}

/// What `next` changes in the `@chunk` settings of `previous`, if anything.
pub fn chunk_settings_change(
    previous: &CollectionVersion,
    next: &CollectionVersion,
) -> Option<ChunkSettingsChange> {
    let (before, after) = (
        sorted_by_name(&previous.chunked_fields),
        sorted_by_name(&next.chunked_fields),
    );
    if !same_ignoring_rules(&before, &after) {
        Some(ChunkSettingsChange::ChunkedFields)
    } else if !same_by(&before, &after, |field| field.splitter_version) {
        Some(ChunkSettingsChange::SplitterVersion)
    } else if !same_by(&before, &after, |field| field.cutter.clone()) {
        Some(ChunkSettingsChange::Cutter)
    } else if !same_by(&before, &after, |field| field.store) {
        Some(ChunkSettingsChange::Store)
    } else if previous.chunk_of != next.chunk_of {
        Some(ChunkSettingsChange::ChunkOf)
    } else if previous.name != next.name && has_chunk_settings(previous) {
        Some(ChunkSettingsChange::Name)
    } else {
        None
    }
}

/// Chunks find their parent by name, so a rename would orphan them.
fn has_chunk_settings(version: &CollectionVersion) -> bool {
    !version.chunked_fields.is_empty() || version.chunk_of.is_some()
}

fn same_ignoring_rules(left: &[&ChunkedField], right: &[&ChunkedField]) -> bool {
    let unruled = |field: &&ChunkedField| ChunkedField {
        splitter_version: DEFAULT_SPLITTER_VERSION,
        cutter: DEFAULT_CUTTER.to_string(),
        store: DEFAULT_STORE,
        ..(*field).clone()
    };
    left.iter().map(unruled).eq(right.iter().map(unruled))
}

/// Reads one `@chunk` setting off a field.
trait FieldRule<Value>: Fn(&ChunkedField) -> Value {}

impl<Rule, Value> FieldRule<Value> for Rule where Rule: Fn(&ChunkedField) -> Value {}

/// Whether both sides agree on `rule` for every field, in name order.
fn same_by<Rule, Value>(left: &[&ChunkedField], right: &[&ChunkedField], rule: Rule) -> bool
where
    Rule: FieldRule<Value>,
    Value: PartialEq,
{
    left.iter()
        .map(|field| rule(field))
        .eq(right.iter().map(|field| rule(field)))
}

/// Order doesn't count: versions stored before the parser sorted them keep SDL order.
fn sorted_by_name(fields: &[ChunkedField]) -> Vec<&ChunkedField> {
    let mut fields: Vec<&ChunkedField> = fields.iter().collect();
    fields.sort_by(|a, b| a.field_name.cmp(&b.field_name));
    fields
}

/// Refuses `next` unless it keeps the `@chunk` settings of `previous`, because
/// existing chunks were cut with them.
pub fn ensure_chunk_settings_kept(
    previous: &CollectionVersion,
    next: &CollectionVersion,
) -> crate::Result<()> {
    match chunk_settings_change(previous, next) {
        Some(changed) => Err(ChunkSettingsError::Changed {
            collection: next.name.clone(),
            version_id: next.version_id.clone(),
            changed,
        }
        .into()),
        None => Ok(()),
    }
}

/// The `@chunk` rules a collection's first version breaks. The SDL never
/// produces these, so they come from a hand-built definition or a peer's block.
pub fn chunk_settings_errors(version: &CollectionVersion) -> Vec<ChunkSettingsError> {
    let mut errors = Vec::new();
    let is_view = version.query.is_some() || version.downsample_source.is_some();
    let mut seen = RapidHashSet::with_capacity(version.chunked_fields.len());
    for chunked in &version.chunked_fields {
        let field = format!("{}.{}", version.name, chunked.field_name);
        if let Err(error) = validate_chunk_max_chars(&field, chunked.max_chars) {
            errors.push(error);
        }
        if !seen.insert(chunked.field_name.as_str()) {
            errors.push(ChunkSettingsError::DuplicateField {
                field: field.clone(),
            });
        }
        let is_chunkable = version
            .field_by_name(&chunked.field_name)
            .is_some_and(|text| {
                text.kind == FieldKind::string()
                    && matches!(
                        text.crdt_type,
                        CType::None | CType::LwwRegister | CType::Text
                    )
            });
        if !is_chunkable {
            errors.push(ChunkSettingsError::NotChunkable {
                field: field.clone(),
            });
        }
        if is_view {
            errors.push(ChunkSettingsError::InView { field });
        }
    }
    if let Some(parent) = &version.chunk_of {
        let expected = chunk_collection_name(&parent.collection, &parent.field_name);
        if version.name != expected {
            errors.push(ChunkSettingsError::WrongChunkCollection {
                collection: version.name.clone(),
                parent: parent.collection.clone(),
                parent_field: parent.field_name.clone(),
                expected,
            });
        }
        if !version.chunked_fields.is_empty() {
            errors.push(ChunkSettingsError::ChunksOfChunks {
                collection: version.name.clone(),
            });
        }
        for field in GENERATED_CHUNK_FIELDS {
            if version.field_by_name(field).is_none() {
                errors.push(ChunkSettingsError::MissingGeneratedField {
                    collection: version.name.clone(),
                    field,
                });
            }
        }
    }
    errors
}

/// Refuses `chunks` unless `parent`, a version of the collection its chunks
/// point at, declares `@chunk` on the field `chunks` names.
pub fn ensure_chunk_parent(
    parent: &CollectionVersion,
    chunks: &CollectionVersion,
) -> crate::Result<()> {
    let Some(named) = &chunks.chunk_of else {
        return Ok(());
    };
    if parent.name == named.collection && parent.chunked_field(&named.field_name).is_some() {
        return Ok(());
    }
    Err(ChunkSettingsError::ParentNotChunked {
        collection: chunks.name.clone(),
        parent: named.collection.clone(),
        parent_field: named.field_name.clone(),
    }
    .into())
}

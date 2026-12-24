//! The cutter and splitter settings a `@chunk` field's definition names.

use chunk_split::split::{Chunk, ChunkConfig, Cut, Cutters};
use schema::ChunkedField;

use crate::error::{Error, Result};

/// The config to cut or check `field`'s chunks with. It fails, rather than cut
/// with other rules, when this node lacks the definition's splitter version.
pub fn chunk_config(collection: &str, field: &ChunkedField) -> Result<ChunkConfig> {
    ChunkConfig::new(
        field.splitter_version,
        field.max_chars as usize,
        field.overlap as usize,
    )
    .map_err(|source| Error::UnknownSplitterVersion {
        field: name(collection, field),
        source,
    })
}

/// The cutter to cut or check `field`'s chunks with, from the cutters this
/// node provides. It fails, like [`chunk_config`], when this node lacks the
/// definition's splitter version or its cutter, so a node never cuts a field
/// differently from its writer.
pub fn chunk_cutter(collection: &str, field: &ChunkedField, cutters: &Cutters) -> Result<Cut> {
    let config = chunk_config(collection, field)?;
    cutters
        .resolve(
            &field.cutter,
            field.cutter_version,
            config,
            field.cutter_hash.as_deref(),
        )
        .map_err(|source| Error::UnknownCutter {
            field: name(collection, field),
            source,
        })
}

/// The chunks `text` cuts into with `field`'s cutter, each checked to hash its
/// own text: peers refuse a chunk whose hash is not its text's, so a cutter
/// that misreports one must not get it stored here either.
pub fn verified_cut(
    collection: &str,
    field: &ChunkedField,
    cutters: &Cutters,
    text: &str,
) -> Result<Vec<Chunk>> {
    let cutter = chunk_cutter(collection, field, cutters)?;
    let chunks = cutter.cut(text).map_err(|source| Error::CutFailed {
        field: name(collection, field),
        source,
    })?;
    if let Some(chunk) = chunks
        .iter()
        .find(|chunk| chunk.hash != chunk_split::hash::text_hash(&chunk.text))
    {
        return Err(Error::CutterMisreportedHash {
            field: name(collection, field),
            hash: chunk.hash.clone(),
        });
    }
    Ok(chunks)
}

/// The chunked field's name, as `Collection.field`, for errors.
fn name(collection: &str, field: &ChunkedField) -> String {
    format!("{collection}.{}", field.field_name)
}

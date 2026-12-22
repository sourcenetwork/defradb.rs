//! Cutting a large `Blob` field into pieces and its list.
//!
//! A value at or below [`pieces::INLINE_LIMIT`] stays beside the document; a
//! larger one is cut with the field's `@pieces` sizes, every piece and the list
//! are put into the DB's piece store, and the field keeps only the list's root.

use defra_core::{BlobBody, BlobValue};
use document::{Document, NormalValue};
use pieces::{PieceSizes, PieceWriter};
use schema::PieceSettings;

use crate::collection::Collection;
use crate::database::DB;

/// Cut every `Blob` field of `doc` whose value is too large to store inline.
///
/// The puts are blind and content-addressed, so running this twice for one
/// value writes nothing the second time; the caller runs it before the
/// transaction so that a retried attempt finds every piece already stored.
pub(crate) async fn cut_blobs(
    db: &DB,
    collection: &Collection,
    doc: &mut Document,
) -> query::error::Result<()> {
    for field in &collection.schema().fields {
        if !field.kind.is_blob() {
            continue;
        }
        let bytes = match doc.get(&field.name) {
            Some(NormalValue::Blob(blob)) => blob.inline_bytes().map(<[u8]>::to_vec),
            _ => None,
        };
        let Some(bytes) = bytes else {
            continue;
        };
        if pieces::is_inline(bytes.len() as u64) {
            continue;
        }
        let (id, root) = cut(db, field.pieces.as_ref(), &bytes).await?;
        let cut = BlobValue::with_body(id, BlobBody::Pieces(root))
            .map_err(|error| query::error::QueryError::execution(format!("cut blob: {error}")))?;
        doc.set(field.name.clone(), NormalValue::Blob(cut))
            .map_err(|error| query::error::QueryError::execution(format!("cut blob: {error}")))?;
    }
    Ok(())
}

/// Store `bytes` cut to `settings` and answer the value's id and its list root.
async fn cut(
    db: &DB,
    settings: Option<&PieceSettings>,
    bytes: &[u8],
) -> query::error::Result<(pieces::ValueId, pieces::ListRoot)> {
    let sizes = sizes(settings)?;
    let mut writer = PieceWriter::with_sizes(sizes, Vec::new())
        .map_err(|error| query::error::QueryError::execution(format!("cut blob: {error}")))?;
    writer
        .write(bytes)
        .map_err(|error| query::error::QueryError::execution(format!("cut blob: {error}")))?;
    let (id, _, list, pieces) = writer
        .finish_with_sink()
        .map_err(|error| query::error::QueryError::execution(format!("cut blob: {error}")))?;
    for piece in &pieces {
        db.piece_store()
            .put(piece.bytes())
            .await
            .map_err(|error| crate::error::storage_query_error(error.into(), "write blob piece"))?;
    }
    let root = db.piece_store().put_list(&list).await.map_err(|error| {
        crate::error::storage_query_error(error.into(), "write blob piece list")
    })?;
    Ok((id, root))
}

/// The cutter sizes a field's `@pieces` settings state, in bytes.
fn sizes(settings: Option<&PieceSettings>) -> query::error::Result<PieceSizes> {
    let Some(settings) = settings else {
        return Ok(PieceSizes::DEFAULT);
    };
    PieceSizes::new(
        settings.min_bytes(),
        settings.avg_bytes(),
        settings.max_bytes(),
    )
    .map_err(|error| query::error::QueryError::execution(format!("cut blob: {error}")))
}

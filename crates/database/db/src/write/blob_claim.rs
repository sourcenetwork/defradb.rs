//! Writes that name an uploaded Blob value by its hash.

use defra_core::{BlobBody, BlobValue, RequestContext};
use document::{Document, NormalValue};
use pieces::{ListRoot, PieceList, ValueId};
use query::error::{QueryError, Result};
use rapidhash::RapidHashSet;
use storage::keys::BlobUploadKey;
use storage::stores::piece_range::ValueRange;

use crate::collection::Collection;
use crate::database::DB;
use crate::write::blob_cut;
use crate::write::blob_writer::BlobWriter;

/// The identity the write is made as. A request that names none writes as
/// `anonymous`.
pub fn uploader(context: &RequestContext) -> &str {
    context.identity().unwrap_or("anonymous")
}

/// Gives every Blob field of `doc` that only names an uploaded value its bytes:
/// inline when the value is short, cut otherwise. The uploader must hold the
/// upload record, or the write is refused.
///
/// `written` limits the fields looked at to the ones the write changed.
pub(crate) async fn claim_blobs(
    db: &DB,
    collection: &Collection,
    doc: &mut Document,
    context: &RequestContext,
    written: Option<&RapidHashSet<String>>,
) -> query::error::Result<()> {
    if !blob_cut::has_blobs(collection) {
        return Ok(());
    }
    Box::pin(claim_named(db, collection, doc, context, written)).await
}

async fn claim_named(
    db: &DB,
    collection: &Collection,
    doc: &mut Document,
    context: &RequestContext,
    written: Option<&RapidHashSet<String>>,
) -> query::error::Result<()> {
    let named: Vec<(&str, ValueId)> = collection
        .schema()
        .fields
        .iter()
        .filter(|field| field.kind.is_blob())
        .filter(|field| written.is_none_or(|fields| fields.contains(&field.name)))
        .filter_map(|field| match doc.get(&field.name) {
            Some(NormalValue::Blob(blob)) if matches!(blob.body(), BlobBody::Identity) => {
                Some((field.name.as_str(), blob.id()))
            }
            _ => None,
        })
        .collect();
    if named.is_empty() {
        return Ok(());
    }

    let who = uploader(context);
    let failed = |error: &dyn std::fmt::Display| {
        QueryError::execution(format!("failed to read blob upload record: {error}"))
    };
    let txn = db.new_txn(true).await.map_err(|error| failed(&error))?;
    let looked: Result<Vec<(&str, ValueId, ListRoot)>> = async {
        let systemstore = txn.systemstore().map_err(|error| failed(&error))?;
        let mut roots = Vec::with_capacity(named.len());
        for (field, id) in named {
            let hash = id.to_cid().to_string();
            let record = systemstore
                .get(&BlobUploadKey::bytes_for(&hash, who))
                .await
                .map_err(|error| failed(&error))?;
            let root = match record {
                None => return Err(QueryError::BlobNotHeld { hash }),
                Some(bytes) => list_root(&bytes).ok_or_else(|| {
                    QueryError::execution(format!(
                        "blob upload record for {hash} names no list root"
                    ))
                })?,
            };
            roots.push((field, id, root));
        }
        Ok(roots)
    }
    .await;
    let discarded = txn.discard();
    let looked = looked?;
    discarded.map_err(|error| failed(&error))?;

    for (field, id, root) in looked {
        let hash = id.to_cid().to_string();
        // From here on the write keeps the value, not the upload it came from.
        let Some(claimed) = blob_cut::Cut::hold(db, root).await? else {
            return Err(QueryError::BlobNotHeld { hash });
        };
        let size = id.size();
        let list =
            db.piece_store().require_list(root).await.map_err(|error| {
                crate::error::storage_query_error(error.into(), "load blob list")
            })?;
        if list.total_len() != size {
            return Err(QueryError::BlobNotHeld { hash });
        }
        let settings = collection
            .schema()
            .fields
            .iter()
            .find(|description| description.name == field)
            .and_then(|description| description.pieces.as_ref());
        let (body, cut) = if pieces::is_inline(size) {
            let bytes = ValueRange::new(db.piece_store().clone(), list)
                .read(0, size)
                .await
                .map_err(|error| {
                    crate::error::storage_query_error(error.into(), "read blob bytes")
                })?;
            (BlobBody::Inline(bytes), None)
        } else {
            let sizes = blob_cut::sizes(settings)?;
            if list.spec() == &pieces::CutSpec::fastcdc_v1(sizes) {
                (BlobBody::Pieces(root), None)
            } else {
                let cut = cut_again(db, list, size, sizes).await?;
                (BlobBody::Pieces(cut.root), Some(cut))
            }
        };
        let value = BlobValue::with_body(id, body)
            .map_err(|error| QueryError::execution(format!("claim blob: {error}")))?;
        match cut {
            Some(cut) => cut.record_in(doc),
            None if matches!(value.body(), BlobBody::Pieces(_)) => doc.record_cut(root),
            None => {}
        }
        let upload = blob_cut::ClaimedUpload {
            kept: db.blob_uploads().kept(),
            uploader: who.to_owned(),
            id,
        };
        claimed.hold_in(doc, Some(upload));
        doc.set(field.to_string(), NormalValue::Blob(value))
            .map_err(|error| QueryError::execution(error.to_string()))?;
    }
    Ok(())
}

/// The list root an upload record's value names.
fn list_root(bytes: &[u8]) -> Option<ListRoot> {
    let cid = cid::Cid::try_from(bytes).ok()?;
    ListRoot::from_cid(&cid).ok()
}

/// Cuts `list`'s bytes again at `sizes`, storing every new piece and list.
async fn cut_again(
    db: &DB,
    list: PieceList,
    size: u64,
    sizes: pieces::PieceSizes,
) -> Result<blob_cut::Cut> {
    let store = db.piece_store().clone();
    let range = ValueRange::new(store.clone(), list);
    let mut writer = BlobWriter::in_memory(store, sizes).map_err(blob_cut::cut_error)?;
    let mut chunks = range
        .chunks(0, size)
        .map_err(|error| crate::error::storage_query_error(error.into(), "read blob bytes"))?;
    while let Some(chunk) = chunks
        .next()
        .await
        .map_err(|error| crate::error::storage_query_error(error.into(), "read blob bytes"))?
    {
        writer.write(&chunk).await.map_err(blob_cut::cut_error)?;
    }
    blob_cut::Cut::finish(writer).await
}

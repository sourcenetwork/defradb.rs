//! Writes that name a stored Blob value by its hash.

use defra_core::{BlobBody, BlobValue, RequestContext};
use document::{BlobClaim, Document, NormalValue};
use pieces::{ListRoot, PieceList, ValueId};
use query::error::{QueryError, Result};
use query::fetcher::BlobSource;
use query::prepared::{FirstMiss, PreparedInputMemo};
use rapidhash::RapidHashSet;
use schema::FieldDescription;
use storage::keys::BlobUploadKey;
use storage::stores::piece_keys::list_key;
use storage::stores::piece_range::ValueRange;
use storage::stores::sealed_range::plain_len;

use crate::collection::Collection;
use crate::database::DB;
use crate::write::blob_writer::BlobWriter;
use crate::write::{blob_cut, blob_source};

/// The identity the write is made as. A request that names none writes as
/// `anonymous`.
pub fn uploader(context: &RequestContext) -> &str {
    context.identity().unwrap_or("anonymous")
}

/// Gives every Blob field of `doc` that only names a stored value its bytes:
/// inline when the value is short, cut otherwise. The writer must have uploaded
/// the value or be able to read a document that holds it, or the write is refused.
///
/// `written` limits the fields looked at to the ones the write changed. Without
/// `inputs` nobody can say what the writer may read, and only uploads count.
pub(crate) async fn claim_blobs(
    db: &DB,
    collection: &Collection,
    doc: &mut Document,
    context: &RequestContext,
    written: Option<&RapidHashSet<String>>,
    inputs: Option<&PreparedInputMemo>,
) -> query::error::Result<()> {
    if !blob_cut::has_blobs(collection) {
        return Ok(());
    }
    Box::pin(claim_named(db, collection, doc, context, written, inputs)).await
}

/// [`claim_blobs`] for new documents. What all of them ask is answered at once.
pub(crate) async fn claim_each<'docs, I>(
    db: &DB,
    collection: &Collection,
    docs: I,
    context: &RequestContext,
    inputs: Option<&PreparedInputMemo>,
) -> query::error::Result<()>
where
    I: IntoIterator<Item = &'docs mut Document>,
{
    if !blob_cut::has_blobs(collection) {
        return Ok(());
    }
    let mut misses = Misses::new(inputs);
    for doc in docs {
        misses.keep(claim_blobs(db, collection, doc, context, None, inputs).await)?;
    }
    misses.finish()
}

/// Goes on past a value nobody has looked for yet, so one round finds them all.
struct Misses<'a> {
    inputs: Option<&'a PreparedInputMemo>,
    first: FirstMiss,
}

impl<'a> Misses<'a> {
    fn new(inputs: Option<&'a PreparedInputMemo>) -> Self {
        Self {
            inputs,
            first: FirstMiss::default(),
        }
    }

    fn keep<T>(&mut self, result: Result<T>) -> Result<Option<T>> {
        if let (Some(inputs), Err(QueryError::NeedsInput(request))) = (self.inputs, &result) {
            inputs.want(request.clone());
        }
        self.first.keep(result)
    }

    fn finish(self) -> Result<()> {
        self.first.finish(())
    }
}

/// Where a named value comes from.
enum Found {
    Upload(BlobSource),
    Document(blob_source::Source),
}

async fn claim_named(
    db: &DB,
    collection: &Collection,
    doc: &mut Document,
    context: &RequestContext,
    written: Option<&RapidHashSet<String>>,
    inputs: Option<&PreparedInputMemo>,
) -> query::error::Result<()> {
    let named: Vec<(&FieldDescription, ValueId)> = collection
        .schema()
        .fields
        .iter()
        .filter(|field| field.kind.is_blob())
        .filter(|field| written.is_none_or(|fields| fields.contains(&field.name)))
        .filter_map(|field| match doc.get(&field.name) {
            Some(NormalValue::Blob(blob)) if matches!(blob.body(), BlobBody::Identity) => {
                Some((field, blob.id()))
            }
            _ => None,
        })
        .collect();
    if named.is_empty() {
        return Ok(());
    }

    let who = uploader(context);
    let ids: Vec<ValueId> = named.iter().map(|(_, id)| *id).collect();
    let uploads = uploads(db, who, &ids).await?;
    let mut misses = Misses::new(inputs);
    let mut found = Vec::with_capacity(named.len());
    for ((field, id), upload) in named.into_iter().zip(uploads) {
        let from = match upload {
            Some(source) => Some(Found::Upload(source)),
            None => misses
                .keep(blob_source::find(db, id, context, inputs).await)?
                .map(Found::Document),
        };
        found.extend(from.map(|from| (field, id, from)));
    }
    misses.finish()?;

    for (field, id, from) in found {
        let body = match from {
            Found::Upload(source) => take_upload(db, field, doc, id, source, who).await?,
            Found::Document(source) => take_from(db, field, doc, id, source).await?,
        };
        let value = BlobValue::with_body(id, body)
            .map_err(|error| QueryError::execution(format!("claim blob: {error}")))?;
        doc.set(field.name.clone(), NormalValue::Blob(value))
            .map_err(|error| QueryError::execution(error.to_string()))?;
    }
    Ok(())
}

/// Where the bytes of each value `who` uploaded are.
async fn uploads(db: &DB, who: &str, ids: &[ValueId]) -> Result<Vec<Option<BlobSource>>> {
    let failed = |error: &dyn std::fmt::Display| {
        QueryError::execution(format!("failed to read blob upload record: {error}"))
    };
    let txn = db.new_txn(true).await.map_err(|error| failed(&error))?;
    let looked: Result<Vec<Option<BlobSource>>> = async {
        let systemstore = txn.systemstore().map_err(|error| failed(&error))?;
        let raw = txn.datastore().map_err(|error| failed(&error))?.root();
        let mut sources = Vec::with_capacity(ids.len());
        for id in ids {
            let hash = id.to_cid().to_string();
            let record = systemstore
                .get(&BlobUploadKey::bytes_for(&hash, who))
                .await
                .map_err(|error| failed(&error))?;
            let source: Option<Result<BlobSource>> = record.map(|bytes| {
                upload_source(&bytes).ok_or_else(|| {
                    QueryError::execution(format!(
                        "blob upload record for {hash} names no list root"
                    ))
                })
            });
            let mut source = source.transpose()?;
            if let Some(upload) = &source {
                // A sweep removes a list before the record that names it.
                let list = list_key(&upload.root().to_cid().to_bytes());
                if !raw.has(&list).await.map_err(|error| failed(&error))? {
                    source = None;
                }
            }
            sources.push(source);
        }
        Ok(sources)
    }
    .await;
    let discarded = txn.discard();
    let looked = looked?;
    discarded.map_err(|error| failed(&error))?;
    Ok(looked)
}

async fn take_upload(
    db: &DB,
    field: &FieldDescription,
    doc: &mut Document,
    id: ValueId,
    source: BlobSource,
    who: &str,
) -> Result<BlobBody> {
    let hash = id.to_cid().to_string();
    let root = source.root();
    // From here on the write keeps the value, not the upload it came from.
    let Some(claimed) = blob_cut::Cut::hold(db, root).await? else {
        return Err(QueryError::BlobNotHeld { hash });
    };
    let size = id.size();
    let list = load_list(db, root).await?;
    let held = match source {
        BlobSource::Clear(_) => Some(list.total_len()),
        BlobSource::Sealed(_) => plain_len(list.total_len()),
    };
    if held != Some(size) {
        return Err(QueryError::BlobNotHeld { hash });
    }
    let body = if matches!(source, BlobSource::Sealed(_)) {
        // The cut that follows takes the bytes from memory and encrypts them again.
        BlobBody::Inline(query::fetcher::read_blob_bytes(db.piece_store(), source, 0, size).await?)
    } else if pieces::is_inline(size) {
        let bytes = ValueRange::new(db.piece_store().clone(), list)
            .read(0, size)
            .await
            .map_err(|error| crate::error::storage_query_error(error.into(), "read blob bytes"))?;
        BlobBody::Inline(bytes)
    } else {
        let sizes = blob_cut::sizes(field.pieces.as_ref())?;
        if list.spec() == &pieces::CutSpec::fastcdc_v1(sizes) {
            doc.record_cut(root);
            BlobBody::Pieces(root)
        } else {
            let cut = cut_again(db, list, size, sizes).await?;
            let body = BlobBody::Pieces(cut.root);
            cut.record_in(doc);
            body
        }
    };
    let upload = blob_cut::ClaimedUpload {
        kept: db.blob_uploads().kept(),
        uploader: who.to_owned(),
        id,
    };
    claimed.hold_in(doc, Some(upload));
    Ok(body)
}

/// The value as another document has it: its own pieces when this field stores
/// them alike, and a new cut of the plain bytes otherwise.
async fn take_from(
    db: &DB,
    field: &FieldDescription,
    doc: &mut Document,
    id: ValueId,
    source: blob_source::Source,
) -> Result<BlobBody> {
    let hash = id.to_cid().to_string();
    let root = source.stored.root();
    // Only the list tells how the value was cut.
    let Some(held) = blob_cut::Cut::hold(db, root).await? else {
        return Err(QueryError::BlobClaimNotLocal { hash });
    };
    let list = load_list(db, root).await?;
    let size = match source.stored {
        BlobSource::Clear(_) => Some(list.total_len()),
        BlobSource::Sealed(_) => plain_len(list.total_len()),
    };
    if size != Some(id.size()) {
        return Err(QueryError::BlobNotHeld { hash });
    }
    let pieces: RapidHashSet<_> = list.entries().iter().map(|entry| entry.hash()).collect();
    let stored = db
        .piece_store()
        .stored_of(&list)
        .await
        .map_err(|error| crate::error::storage_query_error(error.into(), "find blob pieces"))?;
    let whole = stored.len() == pieces.len();

    let sizes = blob_cut::sizes(field.pieces.as_ref())?;
    let clear = matches!(source.stored, BlobSource::Clear(_));
    let alike = clear && list.spec() == &pieces::CutSpec::fastcdc_v1(sizes);
    if !alike && !whole {
        return Err(QueryError::BlobClaimNotLocal { hash });
    }
    let body = if alike {
        if whole {
            doc.record_cut(root);
        }
        BlobBody::Pieces(root)
    } else if clear {
        let cut = cut_again(db, list, id.size(), sizes).await?;
        let body = BlobBody::Pieces(cut.root);
        cut.record_in(doc);
        body
    } else {
        // The cut that follows takes the bytes from memory, so the plain bytes
        // of an encrypted value never reach the disk on their way.
        let bytes =
            query::fetcher::read_blob_bytes(db.piece_store(), source.stored, 0, id.size()).await?;
        BlobBody::Inline(bytes)
    };
    held.hold_in(doc, None);
    doc.record_claim(BlobClaim {
        field: field.name.clone(),
        value: id,
        doc_id: source.doc_id,
        root,
        held: (!whole).then_some(stored),
    });
    Ok(body)
}

async fn load_list(db: &DB, root: ListRoot) -> Result<PieceList> {
    db.piece_store()
        .require_list(root)
        .await
        .map_err(|error| crate::error::storage_query_error(error.into(), "load blob list"))
}

/// What an upload record names: a list by its CID, or an encrypted value by the
/// text of its seal.
pub(crate) fn upload_source(record: &[u8]) -> Option<BlobSource> {
    if let Ok(cid) = cid::Cid::try_from(record) {
        return ListRoot::from_cid(&cid).ok().map(BlobSource::Clear);
    }
    let seal = std::str::from_utf8(record).ok()?.parse().ok()?;
    Some(BlobSource::Sealed(seal))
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

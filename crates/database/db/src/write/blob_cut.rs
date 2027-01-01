//! Cutting a large `Blob` field into pieces and its list.
//!
//! A value at or below [`pieces::INLINE_LIMIT`] stays beside the document; a
//! larger one is cut with the field's `@pieces` sizes, every piece and the list
//! are put into the DB's piece store, and the field keeps only the list's root.
//! A Blob field whose block will be encrypted is cut over sealed bytes, so the
//! pieces never hold the plain value; the value's id stays over the plain bytes.

use std::sync::Arc;

use defra_core::blob::PieceKey;
use defra_core::{BlobBody, BlobValue, RequestContext, SealRef};
use document::{CutHold, Document, NormalValue};
use pieces::PieceSizes;
use query::fetcher::{BlobHeld, BlobSource};
use query::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};
use rapidhash::RapidHashSet;
use schema::PieceSettings;
use storage::stores::piece_holds::PieceHold;

use crate::block::builder::DocRef;
use crate::collection::Collection;
use crate::database::DB;
use crate::write::blob_kept::KeptUploads;
use crate::write::blob_writer::BlobWriter;

/// Whether `written` brings the bytes of a value `doc_id` has no pieces of its own
/// for. Such a write is kept although the value is equal.
pub(crate) async fn brings_bytes(
    systemstore: &datastore::NamespaceView,
    written: &Document,
    stored: &Document,
    field: &str,
    doc_id: &str,
) -> crate::error::Result<bool> {
    let Some(NormalValue::Blob(stored_blob)) = stored.get(field) else {
        return Ok(false);
    };
    let Some(stored_root) = stored_blob.pieces_root() else {
        return Ok(false);
    };
    let Some(NormalValue::Blob(written_blob)) = written.get(field) else {
        return Ok(false);
    };
    let brought = match written_blob.body() {
        BlobBody::Inline(_) => true,
        _ => written_blob
            .pieces_root()
            .is_some_and(|root| written.cut_roots().contains(&root)),
    };
    if !brought {
        return Ok(false);
    }
    Ok(!crate::docid::map::owns_pieces(systemstore, &stored_root, doc_id).await?)
}

/// The large values a request stored. A run after a conflict or a missing input
/// finds them: cutting is work, and a value sealed again makes a new block that
/// nobody signed yet.
#[derive(Clone, Copy)]
pub(crate) struct Seals<'a> {
    inputs: Option<&'a PreparedInputMemo>,
    ordinal: Option<u64>,
}

/// Where one sealed value is remembered.
struct SealSlot<'a> {
    inputs: &'a PreparedInputMemo,
    request: PreparedInputRequest,
}

impl<'a> Seals<'a> {
    /// `ordinal` tells apart the creates of a request that have no ID yet.
    pub(crate) fn of(inputs: Option<&'a PreparedInputMemo>, ordinal: u64) -> Self {
        Self {
            inputs,
            ordinal: Some(ordinal),
        }
    }

    /// Remembers only what is stored in the clear. Creates prepared together have
    /// nothing to tell them apart, and two must not share a key.
    pub(crate) fn clear_only(inputs: Option<&'a PreparedInputMemo>) -> Self {
        Self {
            inputs,
            ordinal: None,
        }
    }

    fn slot(
        &self,
        collection: &Collection,
        doc: &Document,
        field: &str,
        id: pieces::ValueId,
    ) -> query::error::Result<Option<SealSlot<'a>>> {
        let (Some(inputs), Some(ordinal)) = (self.inputs, self.ordinal) else {
            return Ok(None);
        };
        let document = match (doc.id(), super::prepare::prepared_identity(doc)) {
            (Some(doc_id), _) => doc_id.to_string(),
            (None, Some(identity)) => hex::encode(identity.encode()),
            (None, None) => format!("create {ordinal}"),
        };
        let exact = serde_json::to_vec(&(
            "blob-seal-v1",
            collection.collection_id(),
            document,
            field,
            id.to_cid().to_string(),
            id.size(),
        ))
        .map_err(|error| query::error::QueryError::execution(format!("seal blob: {error}")))?;
        Ok(Some(SealSlot {
            inputs,
            request: PreparedInputRequest::new(PreparedInputKind::Encryption, exact),
        }))
    }
}

impl SealSlot<'_> {
    fn get(&self) -> Option<(BlobBody, pieces::ListRoot)> {
        let answer = self.inputs.get(&self.request)?;
        let (key, root) = answer.split_first_chunk::<32>()?;
        let root = kept_root(root)?;
        Some((BlobBody::sealed(root, PieceKey::new(*key)), root))
    }

    fn keep(self, root: pieces::ListRoot, key: &PieceKey) {
        let answer = [key.as_bytes().as_slice(), &root.to_cid().to_bytes()].concat();
        self.inputs.insert(self.request, answer);
    }
}

/// Cut every `Blob` field of `doc` whose value is too large to store inline.
///
/// `sealed` names the fields whose block will be encrypted: their pieces and
/// list are over sealed bytes and carry the key that seals them. A value that
/// arrived sealed without its key takes the key stored for its seal.
///
/// The puts are blind and content-addressed, so running this twice for one
/// value writes nothing the second time. Callers run it before the transaction
/// where they can; a batch cuts inside its first attempt, and a retry finds the cut.
pub(crate) async fn cut_blobs(
    db: &DB,
    collection: &Collection,
    doc: &mut Document,
    sealed: &RapidHashSet<String>,
    seals: Seals<'_>,
    systemstore: Option<&datastore::NamespaceView>,
) -> query::error::Result<()> {
    if !has_blobs(collection) {
        return Ok(());
    }
    Box::pin(cut_fields(db, collection, doc, sealed, seals, systemstore)).await
}

/// Every write passes the cut and the claim, so a collection without a Blob
/// skips them and their state lives on the heap, not in each write's.
pub(crate) fn has_blobs(collection: &Collection) -> bool {
    let fields = &collection.schema().fields;
    fields.iter().any(|field| field.kind.is_blob())
}

async fn cut_fields(
    db: &DB,
    collection: &Collection,
    doc: &mut Document,
    sealed: &RapidHashSet<String>,
    seals: Seals<'_>,
    systemstore: Option<&datastore::NamespaceView>,
) -> query::error::Result<()> {
    for field in collection
        .schema()
        .fields
        .iter()
        .filter(|field| field.kind.is_blob())
    {
        let Some(NormalValue::Blob(blob)) = doc.get(&field.name) else {
            continue;
        };
        let id = blob.id();
        let (body, written) = match blob.body() {
            BlobBody::Sealed(held) if held.key().is_none() => (
                BlobBody::sealed(held.root(), stored_key(db, held.seal()).await?),
                None,
            ),
            BlobBody::Inline(bytes) if !pieces::is_inline(bytes.len() as u64) => {
                let settings = field.pieces.as_ref();
                if sealed.contains(&field.name) {
                    let slot = seals.slot(collection, doc, &field.name, id)?;
                    let (body, cut) = seal_and_cut(db, settings, bytes, slot).await?;
                    (body, Some(cut))
                } else {
                    let cut = cut_once(db, settings, bytes, id, seals.inputs).await?;
                    (BlobBody::Pieces(cut.root), Some(cut))
                }
            }
            BlobBody::Pieces(root)
                if sealed.contains(&field.name)
                    && doc
                        .claims()
                        .iter()
                        .any(|claim| claim.root == *root && claim.held.is_some()) =>
            {
                return Err(query::error::QueryError::BlobClaimNotLocal {
                    hash: id.to_cid().to_string(),
                });
            }
            BlobBody::Pieces(root) if sealed.contains(&field.name) => {
                let bytes = if doc.cut_roots().contains(root) {
                    query::fetcher::read_blob_bytes(
                        db.piece_store(),
                        BlobSource::Clear(*root),
                        0,
                        blob.size(),
                    )
                    .await?
                } else {
                    let request = query::fetcher::BlobRequest {
                        doc_id: doc.id().map(|id| id.to_string()).unwrap_or_default(),
                        source: BlobSource::Clear(*root),
                        offset: 0,
                        len: blob.size(),
                    };
                    let read = match systemstore {
                        Some(store) => {
                            crate::read::blob::owned_bytes(store, db.piece_store(), &request).await
                        }
                        None => crate::read::blob::committed_bytes(db, &request).await,
                    };
                    match read? {
                        BlobHeld::Here(bytes) => bytes,
                        BlobHeld::NotHere(_) => {
                            return Err(query::error::QueryError::BlobNotLocal {
                                field: format!("{}.{}", collection.schema().name, field.name),
                                version: None,
                            });
                        }
                    }
                };
                let slot = seals.slot(collection, doc, &field.name, id)?;
                let (body, cut) = seal_and_cut(db, field.pieces.as_ref(), &bytes, slot).await?;
                (body, Some(cut))
            }
            _ => continue,
        };
        let value = BlobValue::with_body(id, body)
            .map_err(|error| query::error::QueryError::execution(format!("cut blob: {error}")))?;
        if let Some(cut) = written {
            cut.record_in(doc);
        }
        doc.set(field.name.clone(), NormalValue::Blob(value))?;
    }
    retain_named_cuts(collection, doc);
    Ok(())
}

/// A document written before still remembers what that write cut.
fn retain_named_cuts(collection: &Collection, doc: &mut Document) {
    let named: Vec<pieces::ListRoot> = collection
        .schema()
        .fields
        .iter()
        .filter(|field| field.kind.is_blob())
        .filter_map(|field| match doc.get(&field.name) {
            Some(NormalValue::Blob(blob)) => blob.pieces_root(),
            _ => None,
        })
        .collect();
    doc.retain_cuts(&named);
}

/// Keep the stored form, sealed or clear, of an `@immutable` value written again
/// with the same bytes. Another form would look like a changed value, here and on
/// every peer.
pub(crate) async fn keep_immutable_seals(
    datastore: &datastore::NamespaceView,
    collection: &Collection,
    doc: &mut Document,
    doc_short_id: u64,
    modified: &RapidHashSet<String>,
) -> query::error::Result<()> {
    let sealed: RapidHashSet<String> = collection
        .schema()
        .fields
        .iter()
        .filter(|field| field.immutable && modified.contains(&field.name))
        .filter(|field| {
            matches!(doc.get(&field.name), Some(NormalValue::Blob(blob)) if blob.is_sealed())
        })
        .map(|field| field.name.clone())
        .collect();
    let Some(doc_id) = doc.id().filter(|_| !sealed.is_empty()) else {
        return Ok(());
    };
    let Some(stored) = collection
        .get_with_datastore_fields(datastore, doc_short_id, doc_id, &sealed)
        .await
        .map_err(|error| crate::error::index_write_query_error("update", error))?
    else {
        return Ok(());
    };
    for field in &sealed {
        let (Some(NormalValue::Blob(old)), Some(NormalValue::Blob(new))) =
            (stored.get(field), doc.get(field))
        else {
            continue;
        };
        if old.id() == new.id() {
            let old = NormalValue::Blob(old.clone());
            doc.set(field.clone(), old)?;
        }
    }
    retain_named_cuts(collection, doc);
    Ok(())
}

async fn seal_and_cut(
    db: &DB,
    settings: Option<&PieceSettings>,
    bytes: &[u8],
    slot: Option<SealSlot<'_>>,
) -> query::error::Result<(BlobBody, Cut)> {
    if let Some((body, root)) = slot.as_ref().and_then(SealSlot::get) {
        if let Some(cut) = Cut::hold_whole(db, root).await? {
            return Ok((body, cut));
        }
    }
    let key = fresh_key()?;
    let sealed = storage::stores::sealed_range::seal_blocks(bytes, &key)
        .map_err(|error| crate::error::storage_query_error(error.into(), "seal blob"))?;
    let cut = cut(db, settings, &sealed).await?;
    let root = cut.root;
    db.piece_store()
        .put_seal(root, &key)
        .await
        .map_err(|error| crate::error::storage_query_error(error.into(), "write sealed key"))?;
    if let Some(slot) = slot {
        slot.keep(root, &key);
    }
    Ok((BlobBody::sealed(root, key), cut))
}

/// The large inline Blob fields of `doc`, and those in `modified` already cut
/// in the clear: another update may encrypt the field after the cut.
fn cut_or_large(
    collection: &Collection,
    doc: &Document,
    modified: &RapidHashSet<String>,
) -> Vec<String> {
    collection
        .schema()
        .fields
        .iter()
        .filter(|field| field.kind.is_blob())
        .filter(|field| match doc.get(&field.name) {
            Some(NormalValue::Blob(blob)) => match blob.body() {
                BlobBody::Pieces(_) => modified.contains(&field.name),
                BlobBody::Inline(bytes) => !pieces::is_inline(bytes.len() as u64),
                _ => false,
            },
            _ => false,
        })
        .map(|field| field.name.clone())
        .collect()
}

/// The Blob fields of `doc` holding inline bytes over the inline limit, or
/// pieces already cut: a claimed upload arrives as pieces.
fn large_blobs(collection: &Collection, doc: &Document) -> Vec<String> {
    collection
        .schema()
        .fields
        .iter()
        .filter(|field| field.kind.is_blob())
        .filter(|field| {
            matches!(doc.get(&field.name), Some(NormalValue::Blob(blob)) if
                blob.inline_bytes().is_some_and(|bytes| !pieces::is_inline(bytes.len() as u64))
                    || matches!(blob.body(), BlobBody::Pieces(_)))
        })
        .map(|field| field.name.clone())
        .collect()
}

/// The large Blob fields of a create whose block the request encrypts.
pub(crate) fn sealed_on_create(
    collection: &Collection,
    doc: &Document,
    context: &RequestContext,
) -> RapidHashSet<String> {
    let Some(config) = context.encryption() else {
        return RapidHashSet::default();
    };
    large_blobs(collection, doc)
        .into_iter()
        .filter(|field| config.should_encrypt_field(field))
        .collect()
}

/// The large Blob fields of an update whose block is left encrypted: a field
/// keeps its encryption when its earlier block has one, whatever the request
/// asks for, so the decision is the block builder's.
pub(crate) async fn sealed_on_update(
    collection: &Collection,
    doc: &Document,
    context: &RequestContext,
    blockstore: &datastore::NamespaceView,
    headstore: &datastore::NamespaceView,
    identity: DocRef,
    modified: &RapidHashSet<String>,
) -> query::error::Result<RapidHashSet<String>> {
    let large = cut_or_large(collection, doc, modified);
    if large.is_empty() {
        return Ok(RapidHashSet::default());
    }
    let pending = doc
        .write_preparation()
        .map(|prepared| prepared.written_fields.clone())
        .unwrap_or_default();
    let (_, written) = Box::pin(crate::block::builder::doc_scope_fields(
        blockstore,
        headstore,
        identity,
        &large,
        context.encryption(),
        &pending,
    ))
    .await
    .map_err(query::error::QueryError::execution)?;
    Ok(written
        .into_iter()
        .filter(|(_, encrypted)| *encrypted)
        .map(|(field, _)| field)
        .collect())
}

/// [`sealed_on_update`] for a write with no transaction yet: the heads are read
/// at one snapshot of its own.
pub(crate) async fn sealed_on_stored_update(
    db: &DB,
    collection: &Collection,
    doc: &Document,
    context: &RequestContext,
    modified: &RapidHashSet<String>,
) -> query::error::Result<RapidHashSet<String>> {
    if cut_or_large(collection, doc, modified).is_empty() {
        return Ok(RapidHashSet::default());
    }
    let Some(doc_id) = doc.id().cloned() else {
        return Ok(RapidHashSet::default());
    };
    let failed = |error: &dyn std::fmt::Display| {
        query::error::QueryError::execution(format!("failed to read sealed blob fields: {error}"))
    };
    let txn = db.new_txn(true).await.map_err(|error| failed(&error))?;
    let decided: query::error::Result<RapidHashSet<String>> = async {
        let systemstore = txn.systemstore().map_err(|error| failed(&error))?;
        let blockstore = txn.blockstore().map_err(|error| failed(&error))?;
        let headstore = txn.headstore().map_err(|error| failed(&error))?;
        let doc_short_id = match collection.require_doc_identity(&systemstore, &doc_id).await {
            Ok((doc_short_id, _)) => doc_short_id,
            // Sealing is always safe: the write itself reports the missing document.
            Err(crate::error::Error::DocumentNotFound(_)) => {
                return Ok(cut_or_large(collection, doc, modified)
                    .into_iter()
                    .collect());
            }
            Err(error) => return Err(failed(&error)),
        };
        let identity = DocRef::new(collection.resolved_root_id(), doc_short_id);
        sealed_on_update(
            collection,
            doc,
            context,
            &blockstore,
            &headstore,
            identity,
            modified,
        )
        .await
    }
    .await;
    let discarded = txn.discard();
    let decided = decided?;
    discarded.map_err(|error| failed(&error))?;
    Ok(decided)
}

/// Whether the next write of `field` leaves it encrypted, by the heads the document has.
pub(crate) async fn stays_sealed(
    db: &DB,
    collection: &Collection,
    doc_id: &document::DocID,
    field: &str,
) -> query::error::Result<bool> {
    let failed = |error: &dyn std::fmt::Display| {
        query::error::QueryError::execution(format!("failed to read sealed blob fields: {error}"))
    };
    let txn = db.new_txn(true).await.map_err(|error| failed(&error))?;
    let decided: query::error::Result<bool> = async {
        let systemstore = txn.systemstore().map_err(|error| failed(&error))?;
        let blockstore = txn.blockstore().map_err(|error| failed(&error))?;
        let headstore = txn.headstore().map_err(|error| failed(&error))?;
        let doc_short_id = match collection.require_doc_identity(&systemstore, doc_id).await {
            Ok((doc_short_id, _)) => doc_short_id,
            // Sealing is always safe: the write itself reports the missing document.
            Err(crate::error::Error::DocumentNotFound(_)) => return Ok(true),
            Err(error) => return Err(failed(&error)),
        };
        let (_, written) = Box::pin(crate::block::builder::doc_scope_fields(
            &blockstore,
            &headstore,
            DocRef::new(collection.resolved_root_id(), doc_short_id),
            &[field.to_owned()],
            None,
            &rapidhash::RapidHashMap::default(),
        ))
        .await
        .map_err(query::error::QueryError::execution)?;
        Ok(written.get(field).copied().unwrap_or(true))
    }
    .await;
    let discarded = txn.discard();
    let decided = decided?;
    discarded.map_err(|error| failed(&error))?;
    Ok(decided)
}

/// The key of a sealed value read back without it.
async fn stored_key(db: &DB, seal: SealRef) -> query::error::Result<PieceKey> {
    db.piece_store()
        .seal(seal)
        .await
        .map_err(|error| crate::error::storage_query_error(error.into(), "read sealed key"))?
        .ok_or_else(|| {
            query::error::QueryError::execution(format!("no key is stored for sealed value {seal}"))
        })
}

/// A fresh AES-256 key for one sealed value.
pub(crate) fn fresh_key() -> query::error::Result<PieceKey> {
    let key = crypto::generate_aes256()
        .map_err(|error| query::error::QueryError::execution(format!("seal key: {error}")))?;
    let bytes: [u8; 32] = key.try_into().map_err(|_| {
        query::error::QueryError::execution("seal key: generator returned a key of another size")
    })?;
    Ok(PieceKey::new(bytes))
}

/// Keeps the pieces a write uses, and ends the upload they came from once the
/// write is stored.
#[derive(Debug)]
struct WriteHold {
    _pieces: Option<Arc<PieceHold>>,
    upload: Option<ClaimedUpload>,
}

impl CutHold for WriteHold {
    fn stored(&self) {
        if let Some(upload) = &self.upload {
            upload.kept.named(&upload.uploader, upload.id);
        }
    }
}

/// The upload a write took its value from.
#[derive(Debug)]
pub(crate) struct ClaimedUpload {
    pub(crate) kept: Arc<KeptUploads>,
    pub(crate) uploader: String,
    pub(crate) id: pieces::ValueId,
}

/// A stored list and what keeps it from a sweep until a version names it.
pub(crate) struct Cut {
    pub(crate) root: pieces::ListRoot,
    hold: Option<Arc<PieceHold>>,
}

impl Cut {
    /// Holds a list that is stored already, `None` when it is not.
    pub(crate) async fn hold(
        db: &DB,
        root: pieces::ListRoot,
    ) -> query::error::Result<Option<Self>> {
        let store = db.piece_store().for_writer();
        let stored = store
            .hold_list(root)
            .await
            .map_err(|error| crate::error::storage_query_error(error.into(), "hold blob list"))?;
        Ok(stored.then(|| Self {
            root,
            hold: store.hold(),
        }))
    }

    /// Holds a list this request stored, `None` when it or a piece is gone. The run
    /// that stored it may have ended, and its hold with it.
    async fn hold_whole(db: &DB, root: pieces::ListRoot) -> query::error::Result<Option<Self>> {
        let Some(cut) = Self::hold(db, root).await? else {
            return Ok(None);
        };
        let failed = |error: storage::Error| {
            crate::error::storage_query_error(error.into(), "find blob pieces")
        };
        let store = db.piece_store();
        let Some(list) = store.get_list(root).await.map_err(failed)? else {
            return Ok(None);
        };
        let named: RapidHashSet<_> = list.entries().iter().map(|entry| entry.hash()).collect();
        let stored = store.stored_of(&list).await.map_err(failed)?;
        Ok((stored.len() == named.len()).then_some(cut))
    }

    pub(crate) async fn finish(writer: BlobWriter) -> query::error::Result<Self> {
        let hold = writer.pieces_hold();
        let root = writer.finish().await.map_err(cut_error)?.root;
        Ok(Self { root, hold })
    }

    pub(crate) fn record_in(self, doc: &mut Document) {
        doc.record_cut(self.root);
        self.hold_in(doc, None);
    }

    pub(crate) fn hold_in(self, doc: &mut Document, upload: Option<ClaimedUpload>) {
        doc.hold_cut(Arc::new(WriteHold {
            _pieces: self.hold,
            upload,
        }));
    }
}

/// Records which list holds each value `doc` cut.
pub(crate) async fn record_values(
    systemstore: &datastore::NamespaceView,
    doc: &Document,
) -> crate::error::Result<()> {
    if doc.cut_roots().is_empty() {
        return Ok(());
    }
    for name in doc.field_names() {
        if let Some(NormalValue::Blob(blob)) = doc.get(name) {
            crate::docid::map::set_value_list(systemstore, blob).await?;
        }
    }
    Ok(())
}

/// Records which of the write's field blocks names each cut value of `doc`. The
/// field's block and no other: a prune may keep another block of the write.
pub(crate) async fn record_named(
    systemstore: &datastore::NamespaceView,
    blockstore: &datastore::NamespaceView,
    doc: &Document,
    field_cids: &[cid::Cid],
) -> crate::error::Result<()> {
    let named: Vec<(&str, pieces::ListRoot)> = doc
        .field_names()
        .filter_map(|name| match doc.get(name) {
            Some(NormalValue::Blob(blob)) => Some((name, blob.pieces_root()?)),
            _ => None,
        })
        .collect();
    if named.is_empty() {
        return Ok(());
    }
    for cid in field_cids {
        let Some(block) = crate::block::cleanup::load_block(blockstore, cid).await? else {
            continue;
        };
        for (field, root) in &named {
            let holds = match &block.delta {
                defra_core::CrdtDelta::Immutable(delta) => delta.fields.contains_key(*field),
                delta => delta
                    .field()
                    .is_some_and(|delta| delta.field_name == *field),
            };
            if holds {
                crate::docid::map::set_list_named(systemstore, root, cid).await?;
            }
        }
    }
    Ok(())
}

/// Lets a sweep at the pieces `doc` cut only once this transaction has ended.
pub(crate) async fn hold_until_commit(
    systemstore: &datastore::NamespaceView,
    doc: &Document,
) -> query::error::Result<()> {
    let holds = doc.cut_holds().to_vec();
    if holds.is_empty() {
        return Ok(());
    }
    // An aborted transaction drops the callback, and the holds in it.
    let release = storage::corekv::OnCommit::Sync(Box::new(move || {
        for hold in &holds {
            hold.stored();
        }
    }));
    systemstore
        .on_commit(release)
        .await
        .map_err(|error| query::error::QueryError::execution(error.to_string()))
}

fn kept_root(bytes: &[u8]) -> Option<pieces::ListRoot> {
    pieces::ListRoot::from_cid(&cid::Cid::try_from(bytes).ok()?).ok()
}

/// Stores `bytes`, the value `id`, unless this request stored it cut the same way.
async fn cut_once(
    db: &DB,
    settings: Option<&PieceSettings>,
    bytes: &[u8],
    id: pieces::ValueId,
    inputs: Option<&PreparedInputMemo>,
) -> query::error::Result<Cut> {
    let Some(inputs) = inputs else {
        return cut(db, settings, bytes).await;
    };
    let sizes = settings.map(|sizes| (sizes.min_bytes(), sizes.avg_bytes(), sizes.max_bytes()));
    let exact = serde_json::to_vec(&("blob-cut-v1", id.to_cid().to_string(), id.size(), sizes))
        .map_err(|error| query::error::QueryError::execution(format!("cut blob: {error}")))?;
    let request = PreparedInputRequest::new(PreparedInputKind::Allocation, exact);
    if let Some(root) = inputs.get(&request).and_then(|answer| kept_root(&answer)) {
        if let Some(cut) = Cut::hold_whole(db, root).await? {
            return Ok(cut);
        }
    }
    let cut = cut(db, settings, bytes).await?;
    inputs.insert(request, cut.root.to_cid().to_bytes());
    Ok(cut)
}

/// Stores `bytes` cut to `settings`.
async fn cut(db: &DB, settings: Option<&PieceSettings>, bytes: &[u8]) -> query::error::Result<Cut> {
    let mut writer =
        BlobWriter::in_memory(db.piece_store().clone(), sizes(settings)?).map_err(cut_error)?;
    writer.write(bytes).await.map_err(cut_error)?;
    Cut::finish(writer).await
}

/// The cutter error is already a query error; a store error takes the put's context.
pub(crate) fn cut_error(error: crate::error::Error) -> query::error::QueryError {
    match error {
        crate::error::Error::Query(error) => error,
        error => crate::error::storage_query_error(error, "write blob piece"),
    }
}

/// The cutter sizes a field's `@pieces` settings state, in bytes.
pub(crate) fn sizes(settings: Option<&PieceSettings>) -> query::error::Result<PieceSizes> {
    let Some(settings) = settings else {
        return Ok(PieceSizes::DEFAULT);
    };
    PieceSizes::new(
        settings.min_bytes(),
        settings.avg_bytes(),
        settings.max_bytes(),
    )
    .map_err(query::error::QueryError::BlobCut)
}

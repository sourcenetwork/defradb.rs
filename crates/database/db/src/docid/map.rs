//! Doc short-ID allocation and DocID mappings.
//!
//! Mirrors Go's `internal/db/id/document.go`: documents are stored under a
//! node-local `u64` short ID allocated from `/seq/doc`; the systemstore
//! holds the bidirectional mapping between short IDs and the public
//! genesis-CID-derived DocIDs, plus a block-CID -> DocID ownership index.

use bytes::Bytes;
use datastore::NamespaceView;
use kovan::Atom;
use rapidhash::HashMapExt;
use std::sync::Arc;
use storage::corekv::{Key, Store};
use storage::keys::doc_id_index::{
    BlockCIDToDocIDKey, DocIDToDocRefKey, DocRef, DocShortIDSequenceKey, DocShortIDToDocIDAliasKey,
    DocShortIDToDocIDKey,
};
use storage::keys::{PieceHeldKey, PieceOwnerKey, PieceUseKey};
use storage::stores::Systemstore;

use crate::error::{Error, Result};

const DOC_SHORT_ID_RESERVATION_SIZE: u64 = 1024;

#[derive(Clone, Copy, Default)]
struct ReservedRange {
    next: u64,
    remaining: u64,
}

/// Allocates document short IDs from persisted ranges.
///
/// The sequence stores the end of the latest reserved range. A crash, or two
/// callers reserving at once where only one reservation is installed, can leave
/// gaps, but every returned ID remains unique across restarts and DB instances.
pub struct DocShortIdAllocator {
    systemstore: Systemstore,
    range: Atom<ReservedRange>,
    reservation_size: u64,
}

impl DocShortIdAllocator {
    pub(crate) fn new<S>(store: Arc<S>) -> Self
    where
        S: Store + 'static,
    {
        Self::with_reservation_size(store, DOC_SHORT_ID_RESERVATION_SIZE)
    }

    pub fn with_reservation_size<S>(store: Arc<S>, reservation_size: u64) -> Self
    where
        S: Store + 'static,
    {
        assert!(reservation_size > 0, "reservation size must be non-zero");
        Self {
            systemstore: Systemstore::new(store),
            range: Atom::new(ReservedRange::default()),
            reservation_size,
        }
    }

    pub async fn next(&self) -> Result<u64> {
        loop {
            if let Some(id) = self.take_reserved()? {
                return Ok(id);
            }
            self.install_reservation().await?;
        }
    }

    fn take_reserved(&self) -> Result<Option<u64>> {
        loop {
            let range = self.range.load();
            if range.remaining == 0 {
                return Ok(None);
            }
            let id = range.next;
            let mut taken = *range;
            taken.remaining -= 1;
            if taken.remaining > 0 {
                taken.next = id
                    .checked_add(1)
                    .ok_or_else(|| Error::Other("document short-ID sequence exhausted".into()))?;
            }
            if self.range.compare_and_swap(&range, taken).is_ok() {
                return Ok(Some(id));
            }
        }
    }

    async fn install_reservation(&self) -> Result<()> {
        let reserved = ReservedRange {
            next: self.reserve_range().await?,
            remaining: self.reservation_size,
        };
        loop {
            let range = self.range.load();
            if range.remaining > 0 {
                return Ok(());
            }
            if self.range.compare_and_swap(&range, reserved).is_ok() {
                return Ok(());
            }
        }
    }

    async fn reserve_range(&self) -> Result<u64> {
        self.systemstore
            .allocate(&DocShortIDSequenceKey::new().bytes(), self.reservation_size)
            .await
            .map(|range| range.start)
            .map_err(Error::Storage)
    }
}

pub fn decode_sequence(value: Option<Bytes>) -> Result<u64> {
    match value {
        None => Ok(0),
        Some(bytes) => {
            let bytes: [u8; 8] = bytes
                .as_ref()
                .try_into()
                .map_err(|_| Error::Other("invalid persisted document short-ID sequence".into()))?;
            Ok(u64::from_be_bytes(bytes))
        }
    }
}

/// Allocate the next document short ID within a migration transaction.
///
/// Runtime writes must use [`crate::DB::next_doc_short_id`] so the global
/// sequence is not part of the caller's conflict set.
pub async fn next_doc_short_id(systemstore: &NamespaceView) -> Result<u64> {
    let key = DocShortIDSequenceKey::new().bytes();
    let current = decode_sequence(systemstore.get(&key).await.map_err(Error::from)?)?;
    let next = current + 1;
    systemstore
        .set(&key, &next.to_be_bytes())
        .await
        .map_err(Error::from)?;
    Ok(next)
}

/// Advance the document short-ID sequence to at least `minimum`.
///
/// Store migrations can encounter an already-created mapping after an
/// interrupted or mixed-version upgrade. Keeping the allocator above every
/// reused ID prevents a later document from overwriting that mapping.
pub async fn ensure_doc_short_id_sequence_at_least(
    systemstore: &NamespaceView,
    minimum: u64,
) -> Result<()> {
    let key = DocShortIDSequenceKey::new().bytes();
    let current = decode_sequence(systemstore.get(&key).await.map_err(Error::from)?)?;
    if current < minimum {
        systemstore
            .set(&key, &minimum.to_be_bytes())
            .await
            .map_err(Error::from)?;
    }
    Ok(())
}

/// Persist a document's canonical DocID both ways, without an alias entry.
pub(crate) async fn set_canonical_doc_id(
    systemstore: &NamespaceView,
    collection_short_id: u32,
    doc_short_id: u64,
    doc_id: &str,
) -> Result<()> {
    systemstore
        .set(
            &DocShortIDToDocIDKey::new(doc_short_id).bytes(),
            doc_id.as_bytes(),
        )
        .await
        .map_err(Error::from)?;

    if collection_short_id == 0 || doc_short_id == 0 || doc_id.is_empty() {
        return Ok(());
    }

    systemstore
        .set(
            &DocIDToDocRefKey::new(doc_id).bytes(),
            &DocRef::new(collection_short_id, doc_short_id).encode(),
        )
        .await
        .map_err(Error::from)
}

/// Persist the bidirectional short-ID <-> DocID mapping for a document, its
/// canonical DocID being its first alias.
pub async fn set_doc_id_mapping(
    systemstore: &NamespaceView,
    collection_short_id: u32,
    doc_short_id: u64,
    doc_id: &str,
) -> Result<()> {
    set_canonical_doc_id(systemstore, collection_short_id, doc_short_id, doc_id).await?;
    if collection_short_id == 0 || doc_short_id == 0 || doc_id.is_empty() {
        return Ok(());
    }

    systemstore
        .set(
            &DocShortIDToDocIDAliasKey::new(doc_short_id, doc_id).bytes(),
            doc_id.as_bytes(),
        )
        .await
        .map_err(Error::from)
}

/// Resolve a short ID back to its public DocID.
pub async fn get_doc_id(systemstore: &NamespaceView, doc_short_id: u64) -> Result<Option<String>> {
    match systemstore
        .get(&DocShortIDToDocIDKey::new(doc_short_id).bytes())
        .await
        .map_err(Error::from)?
    {
        Some(bytes) => Ok(Some(String::from_utf8(bytes.into()).map_err(|e| {
            Error::InvalidDocument(format!("invalid utf-8 in doc-ID mapping: {e}"))
        })?)),
        None => Ok(None),
    }
}

/// Resolve short IDs to `(DocID, short ID)` in order, skipping IDs with no
/// mapping, and stop once `bound` are mapped (index scan read path).
pub(crate) async fn resolve_doc_id_pairs(
    systemstore: &NamespaceView,
    doc_short_ids: &[u64],
    bound: Option<usize>,
    budget: &mut workers::Budget,
) -> Result<Vec<(String, u64)>> {
    crate::read::index_order::resolve_in_order(doc_short_ids, bound, budget, |short_id| {
        get_doc_id(systemstore, short_id)
    })
    .await
}

/// Resolve doc short IDs to public DocIDs, preserving order and skipping
/// IDs with no mapping (index scan read path).
pub async fn resolve_doc_ids(
    systemstore: &NamespaceView,
    doc_short_ids: &[u64],
) -> Result<Vec<String>> {
    let mut doc_ids = Vec::with_capacity(doc_short_ids.len());
    for doc_short_id in doc_short_ids {
        if let Some(doc_id) = get_doc_id(systemstore, *doc_short_id).await? {
            doc_ids.push(doc_id);
        }
    }
    Ok(doc_ids)
}

/// Resolve short-ID-keyed scores to public-DocID-keyed scores, skipping
/// IDs with no mapping (full-text search read path).
pub async fn resolve_doc_id_scores(
    systemstore: &NamespaceView,
    scores: rapidhash::RapidHashMap<u64, f64>,
) -> Result<rapidhash::RapidHashMap<String, f64>> {
    let mut resolved = rapidhash::RapidHashMap::with_capacity(scores.len());
    for (doc_short_id, score) in scores {
        if let Some(doc_id) = get_doc_id(systemstore, doc_short_id).await? {
            resolved.insert(doc_id, score);
        }
    }
    Ok(resolved)
}

/// Resolve a public DocID to its DocRef (collection + doc short IDs).
pub async fn get_doc_ref(systemstore: &NamespaceView, doc_id: &str) -> Result<Option<DocRef>> {
    let stored = systemstore
        .get(&DocIDToDocRefKey::new(doc_id).bytes())
        .await
        .map_err(Error::from)?;
    decode_doc_ref(stored)
}

/// [`get_doc_ref`] by a read that is never validated: for a reader that
/// decides nothing its transaction writes, such as a page.
pub async fn peek_doc_ref(systemstore: &NamespaceView, doc_id: &str) -> Result<Option<DocRef>> {
    let stored = systemstore
        .get_parts(&DocIDToDocRefKey::new(doc_id).bytes(), &[])
        .await
        .map_err(Error::from)?;
    decode_doc_ref(stored)
}

fn decode_doc_ref(stored: Option<Bytes>) -> Result<Option<DocRef>> {
    stored
        .map(|bytes| DocRef::decode(&bytes).map_err(Error::Storage))
        .transpose()
}

/// The document's short ID when it belongs to the collection.
fn short_id_in(doc_ref: DocRef, collection_short_id: u32) -> Option<u64> {
    (doc_ref.collection_short_id == collection_short_id).then_some(doc_ref.doc_short_id)
}

/// Resolve a public DocID to its short ID within a specific collection.
///
/// Returns `None` when the document is unknown or belongs to a different
/// collection (Go parity: `GetDocShortID`).
pub async fn get_doc_short_id(
    systemstore: &NamespaceView,
    collection_short_id: u32,
    doc_id: &str,
) -> Result<Option<u64>> {
    Ok(get_doc_ref(systemstore, doc_id)
        .await?
        .and_then(|doc_ref| short_id_in(doc_ref, collection_short_id)))
}

/// [`get_doc_short_id`] through [`peek_doc_ref`].
pub async fn peek_doc_short_id(
    systemstore: &NamespaceView,
    collection_short_id: u32,
    doc_id: &str,
) -> Result<Option<u64>> {
    Ok(peek_doc_ref(systemstore, doc_id)
        .await?
        .and_then(|doc_ref| short_id_in(doc_ref, collection_short_id)))
}

/// Register an additional public DocID for an existing document, such as one
/// a migration renamed: the alias resolves through `/d/p` and is enumerable
/// via `/d/r`, without replacing the document's primary `/d/s` entry.
pub async fn set_doc_id_alias(
    systemstore: &NamespaceView,
    collection_short_id: u32,
    doc_short_id: u64,
    alias_doc_id: &str,
) -> Result<()> {
    if collection_short_id == 0 || doc_short_id == 0 || alias_doc_id.is_empty() {
        return Ok(());
    }

    let new_ref = DocRef::new(collection_short_id, doc_short_id);
    if let Some(existing_ref) = get_doc_ref(systemstore, alias_doc_id).await? {
        if existing_ref != new_ref {
            return Err(Error::InvalidDocument(format!(
                "document ID '{alias_doc_id}' already belongs to another document"
            )));
        }
    }

    systemstore
        .set(
            &DocIDToDocRefKey::new(alias_doc_id).bytes(),
            &new_ref.encode(),
        )
        .await
        .map_err(Error::from)?;

    systemstore
        .set(
            &DocShortIDToDocIDAliasKey::new(doc_short_id, alias_doc_id).bytes(),
            alias_doc_id.as_bytes(),
        )
        .await
        .map_err(Error::from)
}

/// Return every public DocID mapped to a document short ID.
pub async fn get_doc_id_aliases(
    systemstore: &NamespaceView,
    doc_short_id: u64,
) -> Result<Vec<String>> {
    use storage::corekv::IterOptions;

    let prefix = DocShortIDToDocIDAliasKey::short_id_prefix(doc_short_id);
    let prefix_len = prefix.len();
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(Error::from)?;

    let mut aliases = Vec::new();
    while let Some(kv) = iter.next().await.map_err(Error::Storage)? {
        if kv.key.len() > prefix_len {
            aliases.push(
                String::from_utf8(kv.key[prefix_len..].to_vec()).map_err(|e| {
                    Error::InvalidDocument(format!("invalid utf-8 in doc-ID alias key: {e}"))
                })?,
            );
        }
    }
    iter.close().await.map_err(Error::Storage)?;
    Ok(aliases)
}

/// Record that a block belongs to a document.
///
/// Field blocks can be byte-identical across documents, so ownership is a
/// set keyed by (block CID, DocID).
pub async fn set_block_doc_id_mapping(
    systemstore: &NamespaceView,
    block_cid: &str,
    doc_id: &str,
) -> Result<()> {
    if block_cid.is_empty() || doc_id.is_empty() {
        return Ok(());
    }
    systemstore
        .set(&BlockCIDToDocIDKey::bytes_for(block_cid, doc_id), &[])
        .await
        .map_err(Error::from)
}

/// Whether `doc_id` owns `block_cid` here: its write or merge has committed.
pub async fn owns_block(
    systemstore: &NamespaceView,
    block_cid: &str,
    doc_id: &str,
) -> Result<bool> {
    Ok(systemstore
        .get(&BlockCIDToDocIDKey::bytes_for(block_cid, doc_id))
        .await?
        .is_some())
}

/// Return every DocID that owns `block_cid`.
pub async fn get_doc_ids_for_block(
    systemstore: &NamespaceView,
    block_cid: &str,
) -> Result<Vec<String>> {
    use storage::corekv::IterOptions;

    if block_cid.is_empty() {
        return Ok(Vec::new());
    }

    let prefix = BlockCIDToDocIDKey::block_prefix(block_cid);
    let prefix_len = prefix.len();
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(Error::from)?;

    let mut doc_ids = Vec::new();
    while let Some(kv) = iter.next().await.map_err(Error::Storage)? {
        if kv.key.len() > prefix_len {
            if let Ok(doc_id) = String::from_utf8(kv.key[prefix_len..].to_vec()) {
                doc_ids.push(doc_id);
            }
        }
    }
    Ok(doc_ids)
}

/// Record that `doc_id` owns the pieces of the Blob list `root` was cut into.
pub async fn set_piece_owner(
    systemstore: &NamespaceView,
    root: &defra_core::ListRoot,
    doc_id: &str,
) -> Result<()> {
    if doc_id.is_empty() {
        return Ok(());
    }
    systemstore
        .set(
            &PieceOwnerKey::bytes_for(&root.to_cid().to_string(), doc_id),
            &[],
        )
        .await
        .map_err(Error::from)
}

/// Record that the field block `block` names the Blob list `root`. The record
/// outlives the block: a sweep asks whether the block is still stored.
pub async fn set_list_named(
    systemstore: &NamespaceView,
    root: &defra_core::ListRoot,
    block: &cid::Cid,
) -> Result<()> {
    let key = PieceUseKey::named_by(&root.to_cid().to_string(), &block.to_string());
    systemstore.set(&key, &[]).await.map_err(Error::from)
}

/// Record which list holds `value`, and what seals it: a writer names a value
/// by its hash, and only this leads from there to the list.
pub async fn set_value_list(
    systemstore: &NamespaceView,
    value: &defra_core::BlobValue,
) -> Result<()> {
    let Some(root) = value.pieces_root() else {
        return Ok(());
    };
    let hash = value.id().to_cid().to_string();
    let key = PieceUseKey::holds_value(&hash, &root.to_cid().to_string());
    let seal = value.seal().map(|seal| seal.to_string());
    systemstore
        .set(&key, seal.unwrap_or_default().as_bytes())
        .await
        .map_err(Error::from)
}

/// The lists that hold the value `hash` names, and how each stores it.
pub(crate) async fn value_lists(
    systemstore: &NamespaceView,
    hash: &str,
) -> Result<Vec<query::fetcher::BlobSource>> {
    use storage::corekv::IterOptions;

    let prefix = PieceUseKey::lists_holding(hash);
    let skip = prefix.len();
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(Error::from)?;
    let mut lists = Vec::new();
    while let Some(record) = iter.next().await.map_err(Error::Storage)? {
        let sealed = !record.value.is_empty();
        let name = if sealed {
            &record.value[..]
        } else {
            &record.key[skip..]
        };
        let source = std::str::from_utf8(name)
            .ok()
            .and_then(|name| query::fetcher::BlobSource::parse(name, sealed).ok());
        lists.extend(source);
    }
    iter.close().await.map_err(Error::Storage)?;
    Ok(lists)
}

/// Record that `doc_id` has the list `root` and only the pieces `held` of it.
pub(crate) async fn set_pieces_held(
    systemstore: &NamespaceView,
    root: &defra_core::ListRoot,
    doc_id: &str,
    held: &[pieces::PieceHash],
) -> Result<()> {
    let root = root.to_cid().to_string();
    systemstore
        .set(&PieceHeldKey::list(&root, doc_id), &[])
        .await
        .map_err(Error::from)?;
    for piece in held {
        let key = PieceHeldKey::piece(&root, doc_id, &piece.to_cid().to_string());
        systemstore.set(&key, &[]).await.map_err(Error::from)?;
    }
    Ok(())
}

/// Whether the field block `block` is recorded as naming the Blob list `root`.
pub async fn is_list_named(
    systemstore: &NamespaceView,
    root: &defra_core::ListRoot,
    block: &cid::Cid,
) -> Result<bool> {
    let key = PieceUseKey::named_by(&root.to_cid().to_string(), &block.to_string());
    Ok(systemstore.get(&key).await?.is_some())
}

/// Whether `doc_id` owns the pieces of the Blob list `root` here.
pub async fn owns_pieces(
    systemstore: &NamespaceView,
    root: &defra_core::ListRoot,
    doc_id: &str,
) -> Result<bool> {
    Ok(systemstore
        .get(&PieceOwnerKey::bytes_for(
            &root.to_cid().to_string(),
            doc_id,
        ))
        .await?
        .is_some())
}

/// Return every DocID that owns the pieces of the Blob list `root`.
pub async fn piece_owners(
    systemstore: &NamespaceView,
    root: &defra_core::ListRoot,
) -> Result<Vec<String>> {
    use storage::corekv::IterOptions;

    let prefix = PieceOwnerKey::prefix_for(&root.to_cid().to_string());
    let prefix_len = prefix.len();
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(Error::from)?;

    let mut doc_ids = Vec::new();
    while let Some(kv) = iter.next().await.map_err(Error::Storage)? {
        if kv.key.len() > prefix_len {
            if let Ok(doc_id) = String::from_utf8(kv.key[prefix_len..].to_vec()) {
                doc_ids.push(doc_id);
            }
        }
    }
    Ok(doc_ids)
}

/// Whether any document owns `block_cid`, by a validated scan: an owner edge
/// for the block written by a transaction that commits first aborts the
/// decision, so a block a concurrent merge adopts is never deleted.
pub async fn block_has_owners(systemstore: &NamespaceView, block_cid: &str) -> Result<bool> {
    use storage::corekv::IterOptions;

    let prefix = BlockCIDToDocIDKey::block_prefix(block_cid);
    let prefix_len = prefix.len();
    let mut iter = systemstore
        .iterator(
            IterOptions::new()
                .with_prefix(prefix)
                .with_keys_only(true)
                .with_validation(true),
        )
        .await
        .map_err(Error::from)?;
    let mut owned = false;
    while let Some(kv) = iter.next().await.map_err(Error::Storage)? {
        if kv.key.len() > prefix_len {
            owned = true;
            break;
        }
    }
    iter.close().await.map_err(Error::Storage)?;
    Ok(owned)
}

/// Resolve the document owners used to authorize a block.
///
/// `Some([])` identifies collection-level/non-document blocks, `Some(owners)`
/// identifies document data, and `None` means a document block has no
/// trustworthy owner yet and must not be served.
pub async fn resolve_block_doc_ids(
    systemstore: &NamespaceView,
    cid: &cid::Cid,
    block: &defra_core::Block,
) -> Result<Option<Vec<String>>> {
    let is_doc_delta = block.delta.field().is_some()
        || matches!(
            block.delta,
            defra_core::CrdtDelta::Immutable(_) | defra_core::CrdtDelta::Composite(_)
        );
    if !is_doc_delta {
        return Ok(Some(Vec::new()));
    }

    let mut doc_ids = get_doc_ids_for_block(systemstore, &cid.to_string()).await?;
    if !doc_ids.is_empty() {
        doc_ids.sort();
        doc_ids.dedup();
        return Ok(Some(doc_ids));
    }

    let is_genesis = block.heads.as_ref().is_none_or(Vec::is_empty)
        && block.delta.priority() == 1
        && matches!(block.delta, defra_core::CrdtDelta::Composite(_));
    if is_genesis {
        return Ok(Some(vec![document::DocID::new_v0(*cid).to_string()]));
    }

    Ok(None)
}

/// Delete the block ownership record for (block CID, DocID).
pub async fn delete_block_doc_id_mapping(
    systemstore: &NamespaceView,
    block_cid: &str,
    doc_id: &str,
) -> Result<()> {
    if block_cid.is_empty() || doc_id.is_empty() {
        return Ok(());
    }
    systemstore
        .delete(&BlockCIDToDocIDKey::bytes_for(block_cid, doc_id))
        .await
        .map_err(Error::from)
}

/// Delete every mapping owned by a short ID (purge path): the
/// short-ID -> DocID entry, all alias entries, and their DocID -> DocRef
/// counterparts.
pub async fn delete_doc_id_mappings(systemstore: &NamespaceView, doc_short_id: u64) -> Result<()> {
    use storage::corekv::IterOptions;

    if doc_short_id == 0 {
        return Ok(());
    }

    let canonical_key = DocShortIDToDocIDKey::new(doc_short_id).bytes();
    if let Some(doc_id) = get_doc_id(systemstore, doc_short_id).await? {
        systemstore
            .delete(&DocIDToDocRefKey::new(&doc_id).bytes())
            .await
            .map_err(Error::from)?;
    }
    systemstore
        .delete(&canonical_key)
        .await
        .map_err(Error::from)?;

    let prefix = DocShortIDToDocIDAliasKey::short_id_prefix(doc_short_id);
    let prefix_len = prefix.len();
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(Error::from)?;

    // Recover each alias DocID from the KEY suffix, not the value: the key
    // is authoritative, so a malformed value can never orphan the reverse
    // (DocID -> DocRef) mapping.
    let mut mappings: Vec<(Vec<u8>, String)> = Vec::new();
    while let Some(kv) = iter.next().await.map_err(Error::Storage)? {
        let doc_id = if kv.key.len() > prefix_len {
            String::from_utf8(kv.key[prefix_len..].to_vec()).map_err(|e| {
                Error::InvalidDocument(format!("invalid utf-8 in doc-ID alias key: {e}"))
            })?
        } else {
            String::new()
        };
        mappings.push((kv.key.clone(), doc_id));
    }
    drop(iter);

    for (key, doc_id) in mappings {
        if !doc_id.is_empty() {
            systemstore
                .delete(&DocIDToDocRefKey::new(&doc_id).bytes())
                .await
                .map_err(Error::from)?;
        }
        systemstore.delete(&key).await.map_err(Error::from)?;
    }
    Ok(())
}

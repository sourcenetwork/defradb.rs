//! When a peer's delete of a chunk may merge.

use datastore::NamespaceView;
use document::{DocID, NormalValue};
use schema::{CHUNK_HASH_FIELD, CHUNK_SOURCE_CID_FIELD, CHUNK_SOURCE_ID_FIELD};

use crate::collection::Collection;
use crate::database::DB;
use crate::error::Result;

/// What a chunk's parent is on this node.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ParentState {
    /// The chunk collection's parent collection is not known here.
    UnknownCollection,
    /// The parent has not arrived, or is mapped but not stored yet.
    NotArrived,
    Deleted,
    /// Live, and whether its text uses the chunk. `None` when the text can't be read here.
    Live(Option<bool>),
}

/// What a peer's delete of a chunk does here.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DeleteVerdict {
    Merge,
    /// It waits, for this reason.
    Wait(&'static str),
    /// Nothing here to delete, so it is dropped and this node may still make the chunk.
    Drop(&'static str),
}

/// Whether a peer's delete of a chunk merges, waits or is dropped.
// Chunks go only with their parent, so a chunk its text uses stays.
pub(crate) async fn delete_verdict(
    db: &DB,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    chunks_col: &Collection,
    chunk_short_id: u64,
    chunk_id: &DocID,
) -> Result<DeleteVerdict> {
    let Some(chunk) = chunks_col
        .get_with_datastore(datastore, chunk_short_id, chunk_id)
        .await?
    else {
        return unstored_verdict(
            db,
            datastore,
            systemstore,
            chunks_col,
            chunk_short_id,
            chunk_id,
        )
        .await;
    };
    // A chunk stored under an older, superseded embedding generation may be
    // deleted even while its parent is live, because the active generation owns
    // the parent's current chunks.
    if chunks_col.schema().embedding_generation.is_some() {
        if let Some(stored_version) = chunks_col.load_version(datastore, chunk_short_id).await? {
            if crate::chunk::replace_late::classify_chunk_version(
                systemstore,
                chunks_col.schema(),
                &stored_version,
            )
            .await?
                == crate::chunk::replace_late::ChunkVersionRelation::OlderGeneration
            {
                return Ok(DeleteVerdict::Merge);
            }
        }
    }
    // A chunk this node can't read shows nothing, so its delete hides nothing.
    let (Some(NormalValue::String(parent_id)), Some(NormalValue::String(hash))) = (
        chunk.get(CHUNK_SOURCE_ID_FIELD),
        chunk.get(CHUNK_HASH_FIELD),
    ) else {
        return Ok(DeleteVerdict::Merge);
    };
    if let Some(NormalValue::String(source)) = chunk.get(CHUNK_SOURCE_CID_FIELD) {
        if !crate::chunk::source::is_merged(systemstore, parent_id, source, None).await? {
            return Ok(DeleteVerdict::Wait(
                "the chunk's parent commit has not merged here",
            ));
        }
    }
    Ok(
        match parent_state(db, datastore, systemstore, chunks_col, parent_id, hash).await? {
            ParentState::UnknownCollection => {
                DeleteVerdict::Wait("the chunk's parent collection is not known here")
            }
            ParentState::NotArrived => DeleteVerdict::Wait("the chunk's parent has not arrived"),
            ParentState::Deleted | ParentState::Live(Some(false)) => DeleteVerdict::Merge,
            ParentState::Live(Some(true)) => {
                DeleteVerdict::Wait("the chunk's parent is live and uses it")
            }
            ParentState::Live(None) => DeleteVerdict::Wait("the chunk's parent is live"),
        },
    )
}

/// What a chunk's delete does here when the chunk is not stored: nothing to
/// delete, unless the chunk's data is left here under a deletion marker and its
/// parent is deleted, so nothing of it is left to store.
async fn unstored_verdict(
    db: &DB,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    chunks_col: &Collection,
    chunk_short_id: u64,
    chunk_id: &DocID,
) -> Result<DeleteVerdict> {
    let preserved = chunks_col
        .get_with_datastore_include_deleted(datastore, chunk_short_id, chunk_id, true)
        .await?
        .map(|(chunk, _)| chunk);
    let Some(NormalValue::String(parent_id)) = preserved
        .as_ref()
        .and_then(|chunk| chunk.get(CHUNK_SOURCE_ID_FIELD))
    else {
        return Ok(DeleteVerdict::Drop("the chunk is not stored here"));
    };
    if parent_presence(db, datastore, systemstore, chunks_col, parent_id).await?
        == ParentPresence::Deleted
    {
        return Ok(DeleteVerdict::Drop(
            defra_core::merge::MergeOutcome::CHUNK_PARENT_IS_DELETED,
        ));
    }
    Ok(DeleteVerdict::Drop("the chunk is not stored here"))
}

/// Whether a chunk's parent exists here and is deleted, without reading its body.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ParentPresence {
    /// The chunk collection's parent collection is not known here.
    UnknownCollection,
    /// The parent has not arrived, or is mapped but not stored yet.
    NotArrived,
    Deleted,
    Live,
}

/// What `parent_id`, the parent of a chunk of `chunks_col`, resolves to here.
enum ResolvedParent {
    UnknownCollection,
    NotArrived,
    Deleted,
    Live(Collection, storage::keys::doc_id_index::DocRef),
}

async fn resolve_parent(
    db: &DB,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    chunks_col: &Collection,
    parent_id: &str,
) -> Result<ResolvedParent> {
    let Some(parent_col) = super::access::parent_collection(db, chunks_col.schema())? else {
        return Ok(ResolvedParent::UnknownCollection);
    };
    let Some(parent_ref) = crate::docid::map::get_doc_ref(systemstore, parent_id).await? else {
        return Ok(ResolvedParent::NotArrived);
    };
    if parent_col
        .is_deleted(datastore, parent_ref.doc_short_id)
        .await?
    {
        return Ok(ResolvedParent::Deleted);
    }
    Ok(ResolvedParent::Live(parent_col, parent_ref))
}

/// Whether the parent `parent_id` of a chunk of `chunks_col` is live, deleted or
/// not known here. It reads no body, so importing a chunk does not cut its parent.
pub(crate) async fn parent_presence(
    db: &DB,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    chunks_col: &Collection,
    parent_id: &str,
) -> Result<ParentPresence> {
    Ok(
        match resolve_parent(db, datastore, systemstore, chunks_col, parent_id).await? {
            ResolvedParent::UnknownCollection => ParentPresence::UnknownCollection,
            ResolvedParent::NotArrived => ParentPresence::NotArrived,
            ResolvedParent::Deleted => ParentPresence::Deleted,
            ResolvedParent::Live(_, _) => ParentPresence::Live,
        },
    )
}

/// The state of the parent `parent_id` of a chunk of `chunks_col` with `hash`.
/// It reads only the chunked field, so an edit of another field does not conflict.
pub(crate) async fn parent_state(
    db: &DB,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    chunks_col: &Collection,
    parent_id: &str,
    hash: &str,
) -> Result<ParentState> {
    let (parent_col, parent_ref) =
        match resolve_parent(db, datastore, systemstore, chunks_col, parent_id).await? {
            ResolvedParent::UnknownCollection => return Ok(ParentState::UnknownCollection),
            ResolvedParent::NotArrived => return Ok(ParentState::NotArrived),
            ResolvedParent::Deleted => return Ok(ParentState::Deleted),
            ResolvedParent::Live(parent_col, parent_ref) => (parent_col, parent_ref),
        };
    let Some(chunked) = chunks_col
        .schema()
        .chunk_of
        .as_ref()
        .and_then(|source| parent_col.schema().chunked_field(&source.field_name))
    else {
        return Ok(ParentState::Live(None));
    };
    let fields = std::iter::once(chunked.field_name.clone()).collect();
    // A merge can map the parent's ID before it stores the parent.
    let Some(parent) = parent_col
        .get_with_datastore_fields(
            datastore,
            parent_ref.doc_short_id,
            &DocID::from_string(parent_id)?,
            &fields,
        )
        .await?
    else {
        return Ok(ParentState::NotArrived);
    };
    let uses = match parent.get(&chunked.field_name) {
        Some(NormalValue::String(text)) => {
            let chunks = crate::chunk::verified_cut(
                parent_col.name(),
                chunked,
                db.options().cutters(),
                text,
            )?;
            Some(chunks.iter().any(|chunk| chunk.hash == hash))
        }
        None | Some(NormalValue::Null) => Some(false),
        Some(_) => None,
    };
    Ok(ParentState::Live(uses))
}

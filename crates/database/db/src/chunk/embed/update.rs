//! The update that writes a chunk's vectors.

use datastore::NamespaceView;
use document::{Document, NormalValue};
use query::update_parts::Run;
use rapidhash::RapidHashSet;
use storage::keys::doc_id_index::DocRef;

use super::error::{Error, Result};
use super::plan::{without_vector, Host, Waiting};
use crate::block::builder::{
    build_document_blocks, insert_computed_blocks, BuildError, ComputedBlocks, DocHeadsSnapshot,
};
use crate::collection::Collection;
use crate::event::emission::{register_publication, TxnBroadcastEvent};
use crate::index::IndexManager;
use crate::write::autocommit::helpers::{load_update_heads, register_block_doc_id_mappings};

/// A chunk's update before it is written: its blocks are built, so whatever
/// they need from outside the transaction is known.
pub(super) struct Update {
    document: Document,
    doc_short_id: u64,
    changed: RapidHashSet<String>,
    heads: DocHeadsSnapshot,
    blocks: ComputedBlocks,
}

/// What became of one chunk.
pub(super) enum Built {
    /// It is gone or holds its vectors, so it owes nothing.
    Nothing,
    Update(Box<Update>),
}

/// Why a chunk's update could not be built.
pub(super) enum Unbuilt {
    /// An input the memo does not hold yet.
    Needs(query::prepared::PreparedInputRequest),
    /// The chunk stays owed; the others go on.
    Chunk(String),
    Page(Error),
}

impl From<crate::error::Error> for Unbuilt {
    fn from(error: crate::error::Error) -> Self {
        // A conflict is the page's to retry, not the chunk's failure.
        if error.is_txn_conflict() || error.is_txn_retry_exhausted() {
            return Self::Page(Error::from(error));
        }
        match Error::from(error) {
            Error::Storage(error) if fails_page(&error) => Self::Page(Error::Storage(error)),
            error => Self::Chunk(error.to_string()),
        }
    }
}

/// Whether the engine failed, which is no fault of the chunk's: its
/// transaction may run again, or the store is in trouble.
fn fails_page(error: &storage::Error) -> bool {
    use storage::Error as E;
    matches!(
        error,
        E::DiscardedTxn
            | E::DBClosed
            | E::TxnConflict
            | E::TxnConflictDetails(_)
            | E::TxnRetryExhausted(_)
            | E::ReadOnlyTxn
            | E::Io(_)
            | E::Iterator(_)
            | E::Backend(_)
            | E::ProjectionPermissionDenied
            | E::ProjectionAcpInput(_)
    )
}

impl From<query::error::QueryError> for Unbuilt {
    fn from(error: query::error::QueryError) -> Self {
        use query::error::QueryError as E;
        match error {
            E::Storage(error) if fails_page(&error) => Self::Page(Error::Storage(error)),
            error @ (E::TransactionConflict(_) | E::TransactionRetryExhausted(_)) => {
                Self::Page(error.into())
            }
            error => Self::Chunk(error.to_string()),
        }
    }
}

/// Reads the chunk as `datastore` sees it, deciding on its vectors and its
/// deletion marker, and builds the update that gives it the ones it lacks.
pub(super) async fn build(
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    collection: &Collection,
    host: &Host,
    item: u64,
    waiting: &Waiting,
) -> std::result::Result<Built, Unbuilt> {
    let Some(doc_id) = crate::docid::map::get_doc_id(systemstore, item).await? else {
        return Ok(Built::Nothing);
    };
    let doc_id = document::DocID::from_string(&doc_id)
        .map_err(|e| Unbuilt::Chunk(format!("invalid chunk DocID: {e}")))?;
    let decided: RapidHashSet<String> = collection
        .schema()
        .vector_embeddings
        .iter()
        .map(|embedding| embedding.field_name.clone())
        .collect();
    let Some(mut document) = collection
        .get_with_datastore_fields(datastore, item, &doc_id, &decided)
        .await?
    else {
        return Ok(Built::Nothing);
    };
    let missing: Vec<String> = without_vector(collection, &document)
        .into_iter()
        .map(|embedding| embedding.field_name.clone())
        .collect();
    let mut changed = RapidHashSet::default();
    for wanted in &waiting.vectors {
        let Some(vector) = wanted
            .vector
            .as_ref()
            .filter(|_| missing.contains(&wanted.field))
        else {
            continue;
        };
        document
            .set(&wanted.field, NormalValue::Float64Array(vector.to_vec()))
            .map_err(|e| Unbuilt::Chunk(e.to_string()))?;
        changed.insert(wanted.field.clone());
    }
    if changed.is_empty() {
        return Ok(Built::Nothing);
    }
    let heads = load_update_heads(collection, datastore, item).await?;
    let blocks = build_document_blocks(
        &datastore.sibling(storage::namespace::Namespace::Blockstore),
        &datastore.sibling(storage::namespace::Namespace::Headstore),
        &document,
        collection.schema(),
        DocRef::new(collection.resolved_root_id(), item),
        Some(&changed),
        None,
        host.context.signing(),
        host.kms.as_ref(),
        Some(&host.memo),
        Some(heads.clone()),
    )
    .await
    .map_err(|error| match error {
        BuildError::NeedsInput(request) => Unbuilt::Needs(request),
        BuildError::Core(error) => Unbuilt::Chunk(error.to_string()),
        error @ BuildError::SignatureVerification(_) => Unbuilt::Chunk(error.to_string()),
        BuildError::Message(message) => Unbuilt::Chunk(message),
    })?;
    Ok(Built::Update(Box::new(Update {
        document,
        doc_short_id: item,
        changed,
        heads,
        blocks,
    })))
}

impl Update {
    /// Writes the vectors, their index entries and the update's blocks, and
    /// publishes the update as the parent's chunk.
    pub(super) async fn write(
        self,
        txn: &datastore::BasicTxn,
        collection: &Collection,
        index_manager: &IndexManager,
        host: &Host,
        parent: Option<&crate::event::emission::FollowedParent>,
    ) -> std::result::Result<(), Unbuilt> {
        let datastore = txn.datastore();
        let systemstore = txn.systemstore();
        collection
            .update_with_indexes_parts(
                &datastore,
                &self.document,
                self.doc_short_id,
                index_manager,
                Some((&self.changed, &self.heads, Run::First)),
            )
            .await?;
        insert_computed_blocks(
            &txn.blockstore(),
            &txn.headstore(),
            &self.blocks,
            None,
            Some(&host.index_requests),
        )
        .await?;
        let block = self.blocks.block_result;
        register_block_doc_id_mappings(&systemstore, &block, &block.doc_id).await?;
        crate::event::updates::record(
            &systemstore,
            collection.resolved_root_id(),
            &block.doc_id,
            self.doc_short_id,
            &block.cid.to_string(),
        )
        .await?;
        register_publication(
            |callback| txn.on_commit_shared(callback).map_err(publication_error),
            host.bus.as_ref(),
            host.broadcaster.as_ref(),
            host.release.as_ref(),
            TxnBroadcastEvent {
                collection_name: collection.name().to_string(),
                collection_id: collection.collection_id().to_string(),
                doc_id: block.doc_id,
                doc_cid: block.cid,
                doc_block: block.block,
                document_json: crate::chunk::sync::json(&self.document),
                collection_block: None,
                creator_did: None,
                follows: parent.cloned(),
            },
            // No client asked for this write, so no subscriber skips it as its own.
            None,
        )?;
        Ok(())
    }
}

fn publication_error(error: datastore::Error) -> crate::error::Error {
    crate::error::Error::Other(format!("failed to register a chunk's update: {error}"))
}

/// Where an [`Unbuilt`] chunk's failure goes: the chunk's own, or the page's.
pub(super) fn chunk_failure(unbuilt: Unbuilt) -> Result<String> {
    match unbuilt {
        Unbuilt::Chunk(why) => Ok(why),
        Unbuilt::Needs(request) => Ok(format!(
            "a {:?} input changed while the vector was written",
            request.kind()
        )),
        Unbuilt::Page(error) => Err(error),
    }
}

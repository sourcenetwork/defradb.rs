//! The one create pipeline. Every create, whoever owns its transaction, forms
//! each document fully in memory and computes every block before anything is
//! stored: [`embed`], then [`prepare_keys`] and [`compute`] (or
//! [`compute_many`]), then [`persist`] inside the transaction. The mutators
//! only own the transaction, node access, ACP registration, events and commit.

use std::sync::Arc;

use bytes::Bytes;
use cid::Cid;
use defra_core::RequestContext;
use document::{DocID, Document};
use query::prepared::PreparedInputMemo;

use crate::block::builder::{
    compute_document_blocks_with_inputs, insert_computed_blocks, ComputedBlocks, DocRef,
};
use crate::collection::Collection;
use crate::database::DB;
use crate::index::IndexManager;
use crate::write::autocommit::helpers::{register_created_doc, write_branchable_collection_block};
use crate::write::prepare::{prepared_identity, PreparedCreateBlocks};
use crate::write::WriteStores;

mod gate;
#[cfg(feature = "native")]
mod runs;
#[cfg(test)]
#[path = "../../tests/write/create_schema_binding.rs"]
mod schema_binding_tests;

/// A stored create: the document under its derived ID, its composite block
/// and, for a branchable collection, the collection block.
pub(crate) struct Created {
    pub doc_id: DocID,
    pub doc: Document,
    pub cid: Cid,
    pub block: Bytes,
    pub collection_block: Option<(Cid, Bytes)>,
}

/// Generate the document's embeddings: from `inputs` when the caller keeps a
/// memo of prepared inputs (a miss is a `NeedsInput`), fetched otherwise.
pub(crate) async fn embed(
    db: &DB,
    collection: &Collection,
    doc: &mut Document,
    inputs: Option<&PreparedInputMemo>,
) -> query::error::Result<()> {
    let config = db.options().embedding_config();
    let embeddings = &collection.schema().vector_embeddings;
    match inputs {
        Some(inputs) => crate::search::embedding::set_embedding_from_inputs(
            embeddings,
            doc,
            true,
            &rapidhash::RapidHashSet::default(),
            &config,
            inputs,
        )
        .map(|_| ()),
        None => crate::search::embedding::set_embedding_with(
            db.remote_inputs().embeddings(),
            embeddings,
            doc,
            true,
            None,
            &config,
        )
        .await
        .map(|_| ())
        .map_err(|error| query::error::QueryError::execution(format!("embedding error: {error}"))),
    }
}

/// Give the document its storage identity without minting any key: with a
/// KMS configured, the block builder then asks the memo for each key.
pub(crate) fn seed_identity(db: &DB, doc: &mut Document, identity: DocRef) {
    if doc.write_preparation().is_some() {
        return;
    }
    let mut preparation =
        document::WritePreparation::new(identity.collection_short_id, identity.doc_short_id);
    preparation.set_requires_kms_keys(db.kms().is_some());
    doc.set_write_preparation(Arc::new(preparation));
}

/// The document's identity: the one its preparation names, else a fresh short
/// ID in `collection`.
pub(crate) async fn identity(
    db: &DB,
    collection: &Collection,
    doc: &Document,
) -> query::error::Result<DocRef> {
    if let Some(identity) = prepared_identity(doc) {
        return Ok(identity);
    }
    let short_id = db
        .next_doc_short_id()
        .await
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    Ok(DocRef::new(collection.resolved_root_id(), short_id))
}

/// The storage identity of an attempt's `ordinal`-th create. The short ID is
/// drawn once and kept in the memo, so every later run of the same statement
/// or attempt gives that create the same ID, and the KMS keys asked for under
/// it are found.
pub(crate) async fn memo_identity(
    db: &DB,
    collection: &Collection,
    memo: &PreparedInputMemo,
    ordinal: u64,
) -> query::error::Result<DocRef> {
    let request = query::prepared::PreparedInputRequest::new(
        query::prepared::PreparedInputKind::Allocation,
        [b"doc-short-id-v1".as_slice(), &ordinal.to_be_bytes()].concat(),
    );
    let drawn = match memo.get(&request) {
        Some(drawn) => drawn,
        None => {
            let short_id = db
                .next_doc_short_id()
                .await
                .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
            memo.insert(request, short_id.to_be_bytes().as_slice())
        }
    };
    let short_id = <[u8; 8]>::try_from(drawn.as_ref())
        .map(u64::from_be_bytes)
        .map_err(|_| query::error::QueryError::execution("invalid prepared document short ID"))?;
    Ok(DocRef::new(collection.resolved_root_id(), short_id))
}

/// Mint the document's encryption keys through the KMS, unless a preparation
/// already carries them (or names the memo as their source).
pub(crate) async fn prepare_keys(
    db: &DB,
    doc: &mut Document,
    identity: DocRef,
    context: &RequestContext,
) -> query::error::Result<()> {
    if prepared_identity(doc).is_some() {
        return Ok(());
    }
    crate::write::prepare::prepare_keys(db, doc, identity, None, context.encryption()).await
}

/// Every block of one document, computed without touching storage. Blocks
/// prepared before the request reached the database are reused while they
/// name this identity and the complete schema they were built against is
/// still current. `no_owner` is `DB::states_no_owner` for the request.
pub(crate) fn compute(
    collection: &Collection,
    doc: &Document,
    identity: DocRef,
    context: &RequestContext,
    inputs: Option<&PreparedInputMemo>,
    no_owner: bool,
) -> query::error::Result<ComputedBlocks> {
    if let Some(prepared) = doc
        .write_preparation()
        .and_then(|write| write.payload::<PreparedCreateBlocks>())
        .filter(|prepared| {
            crate::collection::loader::same_schema(&prepared.schema, collection.schema())
                && prepared.computed.doc_short_id == identity.doc_short_id
        })
    {
        return Ok(prepared.computed.clone());
    }
    compute_document_blocks_with_inputs(
        collection.crdts(),
        doc,
        collection.schema(),
        identity,
        context.encryption(),
        context.signing(),
        inputs,
        no_owner,
    )
    .map_err(|error| error.into_query_error_in("failed to compute document blocks"))
}

/// Every document's blocks, in order: spread over a pool's workers and this
/// task on native, sequential on WASM. Every document's missing inputs join
/// one wave; any other failure aborts the batch, since without blocks there is
/// no derived DocID.
pub(crate) async fn compute_many(
    db: &DB,
    collection: &Collection,
    docs: Vec<(Document, DocRef)>,
    context: &RequestContext,
    inputs: Option<&PreparedInputMemo>,
) -> query::error::Result<Vec<(Document, DocRef, ComputedBlocks)>> {
    let identities: Vec<_> = docs.iter().map(|(_, identity)| *identity).collect();
    #[cfg(feature = "native")]
    let computed = {
        // The database's pool, else the process's default pool; on a worker
        // before the default pool has started (starting it would block the
        // worker), all here.
        let pool = match db.resolve_pool() {
            Ok(pool) => Some(pool),
            Err(workers::Error::OnWorker) => None,
            Err(error) => {
                return Err(query::error::QueryError::execution(format!(
                    "no worker pool can compute the document blocks: {error}"
                )));
            }
        };
        runs::compute_blocks(
            pool.as_ref(),
            db.crdts(),
            docs,
            &collection.shared_schema(),
            context,
            inputs,
            db.states_no_owner(collection.schema(), context),
        )
        .await?
    };
    #[cfg(not(feature = "native"))]
    let computed: Vec<_> = {
        let no_owner = db.states_no_owner(collection.schema(), context);
        docs.into_iter()
            .map(|(doc, identity)| {
                let blocks = compute_document_blocks_with_inputs(
                    collection.crdts(),
                    &doc,
                    collection.schema(),
                    identity,
                    context.encryption(),
                    context.signing(),
                    inputs,
                    no_owner,
                );
                (doc, blocks)
            })
            .collect()
    };
    let mut first_miss = None;
    let mut out = Vec::with_capacity(computed.len());
    for ((doc, blocks), identity) in computed.into_iter().zip(identities) {
        match blocks {
            Ok(blocks) => out.push((doc, identity, blocks)),
            Err(crate::block::builder::BuildError::NeedsInput(request)) => {
                first_miss.get_or_insert(request);
            }
            Err(error) => {
                return Err(error.into_query_error_in("failed to compute document blocks"))
            }
        }
    }
    match first_miss {
        Some(request) => Err(query::error::QueryError::NeedsInput(request)),
        None => Ok(out),
    }
}

/// Store a computed document inside the caller's transaction: validate it,
/// insert its blocks and heads, map its DocID, write its local document and
/// indexes, and append the branchable collection block.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn persist(
    db: &DB,
    stores: &WriteStores<'_>,
    collection_name: &str,
    collection: &Collection,
    index_manager: &IndexManager,
    doc: &Document,
    computed: &ComputedBlocks,
    context: &RequestContext,
    inputs: Option<&PreparedInputMemo>,
) -> query::error::Result<Created> {
    db.validate_downsample_write(
        stores.datastore,
        stores.systemstore,
        collection,
        doc,
        None,
        stores.staged_downsamples,
    )
    .await
    .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    let proof_orders = if collection.schema().proof_history {
        if context.batch_session().is_some() {
            return Err(query::error::QueryError::execution(
                "proof history requires unsigned writes",
            ));
        }
        Some(
            computed
                .proof_field_orders(collection.schema())
                .map_err(|error| query::error::QueryError::execution(error.to_string()))?,
        )
    } else {
        None
    };
    let prepared = collection
        .prepare_create_value(
            stores.datastore,
            doc,
            computed.doc_short_id,
            index_manager,
            proof_orders.as_ref(),
        )
        .await
        .map_err(|e| crate::error::index_write_query_error("create", e))?;
    insert_computed_blocks(
        stores.blockstore,
        stores.headstore,
        computed,
        context.batch_session(),
        Some(&db.owed.requests),
    )
    .await
    .map_err(|error| {
        query::error::QueryError::execution(format!(
            "failed to write document blocks for create on collection {collection_name}: {error}"
        ))
    })?;
    let block_result = &computed.block_result;
    let gate = gate::create_gate(
        db,
        stores.systemstore,
        collection,
        doc,
        &block_result.doc_id,
        context,
        inputs,
    )
    .await?;
    let doc_id = register_created_doc(
        db.document_acp(),
        context,
        stores.systemstore,
        stores.datastore,
        collection,
        doc,
        computed.doc_short_id,
        block_result,
        gate,
    )
    .await?;
    // The source document keeps its ID unset through validation; series and
    // index persistence need the derived one.
    let mut doc = doc.clone();
    doc.set_id(doc_id.clone());
    collection
        .create_prepared_with_indexes(
            stores.datastore,
            &doc,
            computed.doc_short_id,
            index_manager,
            prepared,
        )
        .await
        .map_err(|e| crate::error::index_write_query_error("create", e))?;
    let collection_block = write_branchable_collection_block(
        db,
        collection_name,
        collection,
        stores.blockstore,
        stores.headstore,
        block_result.cid,
        computed.doc_short_id,
        context,
        inputs,
    )
    .await?;
    Ok(Created {
        doc_id,
        doc,
        cid: block_result.cid,
        block: block_result.block.clone(),
        collection_block,
    })
}

impl Created {
    /// The mutator's result: the document without its write preparation, the
    /// commit's blocks attached.
    pub(crate) fn into_result(mut self) -> query::mutator::CreateResult {
        self.doc.clear_write_preparation();
        if self.block.is_empty() {
            return query::mutator::CreateResult::new(self.doc_id, self.doc);
        }
        let mut result =
            query::mutator::CreateResult::with_commit(self.doc_id, self.doc, self.cid, self.block);
        if let Some((cid, block)) = self.collection_block {
            result.broadcast_cid = Some(cid);
            result.broadcast_block = Some(block);
        }
        result
    }
}

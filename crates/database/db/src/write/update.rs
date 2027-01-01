//! The one update pipeline. Every update, whoever owns its transaction,
//! writes its document's changed parts with [`write_local`], then builds
//! every block before storing any with [`write_blocks`]. The mutators only
//! own the transaction, the document's identity and heads, events and commit.

use bytes::Bytes;
use cid::Cid;
use defra_core::RequestContext;
use document::Document;
use query::prepared::PreparedInputMemo;
use query::update_parts::Run;

use crate::block::builder::{
    build_document_blocks, insert_computed_blocks, ComputedBlocks, DocHeadsSnapshot, DocRef,
};
use crate::collection::Collection;
use crate::database::DB;
use crate::index::IndexManager;
use crate::write::autocommit::helpers::{
    prepare_local_update, register_block_doc_id_mappings, register_piece_owners,
    write_branchable_collection_block,
};
use crate::write::WriteStores;

/// The document an update writes, by its storage short ID and its DocID.
pub(crate) struct Target<'a> {
    pub collection_name: &'a str,
    pub collection: &'a Collection,
    pub doc_short_id: u64,
    pub doc_id: &'a str,
}

/// A stored update: its composite block and, for a branchable collection,
/// the collection block.
pub(crate) struct Updated {
    pub cid: Cid,
    pub block: Bytes,
    pub collection_block: Option<(Cid, Bytes)>,
}

/// Validate the update and write the document's changed parts and indexes.
/// `modified_fields` grows by the embeddings the change regenerates.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_local(
    db: &DB,
    stores: &WriteStores<'_>,
    target: &Target<'_>,
    doc: &mut Document,
    index_manager: &IndexManager,
    modified_fields: &mut rapidhash::RapidHashSet<String>,
    heads: &DocHeadsSnapshot,
    run: Run,
    inputs: &PreparedInputMemo,
    context: &RequestContext,
) -> query::error::Result<Option<ComputedBlocks>> {
    db.validate_downsample_write(
        stores.datastore,
        stores.systemstore,
        target.collection,
        doc,
        Some(modified_fields),
        stores.staged_downsamples,
    )
    .await
    .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    prepare_local_update(
        stores.datastore,
        target.collection,
        doc,
        target.doc_short_id,
        modified_fields,
        heads,
        &db.options().embedding_config(),
        inputs,
    )
    .await?;
    let built = if target.collection.schema().proof_history {
        if context.batch_session().is_some() {
            return Err(query::error::QueryError::execution(
                "proof history requires unsigned writes",
            ));
        }
        Some(
            build_update(
                db,
                stores,
                target,
                doc,
                modified_fields,
                heads.clone(),
                context,
                Some(inputs),
            )
            .await?,
        )
    } else {
        None
    };
    let orders = built
        .as_ref()
        .map(|blocks| blocks.proof_field_orders(target.collection.schema()))
        .transpose()
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    target
        .collection
        .update_with_indexes_parts(
            stores.datastore,
            doc,
            target.doc_short_id,
            index_manager,
            Some((modified_fields, heads, run)),
            orders.as_ref(),
        )
        .await
        .map_err(|error| match error {
            crate::Error::DocumentNotFound(id) => query::error::QueryError::document_not_found(id),
            other => crate::error::index_write_query_error("update", other),
        })?;
    Ok(built)
}

#[allow(clippy::too_many_arguments)]
async fn build_update(
    db: &DB,
    stores: &WriteStores<'_>,
    target: &Target<'_>,
    doc: &mut Document,
    modified_fields: &rapidhash::RapidHashSet<String>,
    heads: DocHeadsSnapshot,
    context: &RequestContext,
    inputs: Option<&PreparedInputMemo>,
) -> query::error::Result<ComputedBlocks> {
    let collection = target.collection;
    build_document_blocks(
        stores.blockstore,
        stores.headstore,
        doc,
        collection.schema(),
        DocRef::new(collection.resolved_root_id(), target.doc_short_id),
        Some(modified_fields),
        context.encryption(),
        context.signing(),
        db.kms().as_ref(),
        inputs,
        Some(heads),
    )
    .await
    .map_err(|error| {
        error.into_query_error_in(&format!(
            "failed to write document blocks for update on collection {}",
            target.collection_name,
        ))
    })
}

/// Build the blocks for the modified fields on top of `heads`, then store
/// them, map them to the document, and append the collection block.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_blocks(
    db: &DB,
    stores: &WriteStores<'_>,
    target: &Target<'_>,
    doc: &mut Document,
    modified_fields: &rapidhash::RapidHashSet<String>,
    heads: DocHeadsSnapshot,
    context: &RequestContext,
    inputs: Option<&PreparedInputMemo>,
    prebuilt: Option<ComputedBlocks>,
    cut_roots: &[defra_core::ListRoot],
) -> query::error::Result<Updated> {
    let collection = target.collection;
    register_piece_owners(stores.systemstore, cut_roots, target.doc_id).await?;
    if collection.schema().is_dagless {
        if context
            .encryption()
            .is_some_and(|config| config.is_enabled())
        {
            collection.schema().require_history("field encryption")?;
        }
        let written = crate::write::dagless::changed(target.doc_id, heads.max_priority() + 1)?;
        collection.resolve_update_fields(doc, modified_fields);
        return Ok(Updated {
            cid: written.cid,
            block: written.block,
            collection_block: None,
        });
    }
    let built = match prebuilt {
        Some(blocks) => blocks,
        None => {
            build_update(
                db,
                stores,
                target,
                doc,
                modified_fields,
                heads,
                context,
                inputs,
            )
            .await?
        }
    };
    insert_computed_blocks(
        stores.blockstore,
        stores.headstore,
        &built,
        context.batch_session(),
        Some(&db.owed.requests),
    )
    .await
    .map_err(|error| {
        query::error::QueryError::execution(format!(
            "failed to write document blocks for update on collection {}: {error}",
            target.collection_name
        ))
    })?;
    register_block_doc_id_mappings(stores.systemstore, &built.block_result, target.doc_id).await?;
    crate::event::updates::record(
        stores.systemstore,
        collection.resolved_root_id(),
        target.doc_id,
        target.doc_short_id,
        &built.block_result.cid.to_string(),
    )
    .await
    .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    let collection_block = write_branchable_collection_block(
        db,
        target.collection_name,
        collection,
        stores.blockstore,
        stores.headstore,
        built.block_result.cid,
        target.doc_short_id,
        context,
        inputs,
    )
    .await?;
    collection.resolve_update_fields(doc, modified_fields);
    Ok(Updated {
        cid: built.block_result.cid,
        block: built.block_result.block,
        collection_block,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_update_materializes_the_cid_of_the_block_it_commits() {
        workers::block_on(async {
            let db = std::sync::Arc::new(
                DB::open(storage::RegolithStore::in_memory().unwrap())
                    .await
                    .unwrap(),
            );
            let context = RequestContext::ambient();
            db.add_collection(&context, "type Entry { title: String }")
                .await
                .unwrap();
            let mut schema = db
                .get_collection("Entry")
                .unwrap()
                .unwrap()
                .schema()
                .clone();
            schema.proof_history = true;
            let collection = Collection::new(schema.clone(), db.crdts().clone());
            let root = collection.resolved_root_id();
            let index_manager = IndexManager::new(root);
            let mut doc = Document::new(schema);
            doc.set("title", document::NormalValue::String("first".into()))
                .unwrap();
            let created = crate::block::builder::compute_document_blocks(
                db.crdts(),
                &doc,
                collection.schema(),
                DocRef::new(root, 1),
                None,
                None,
            )
            .unwrap();
            let id = created.block_result.doc_id.clone();
            doc.set_id(document::DocID::from_string(&id).unwrap());
            let txn = db.new_txn(false).await.unwrap();
            let datastore = txn.datastore().unwrap();
            let systemstore = txn.systemstore().unwrap();
            let blockstore = txn.blockstore().unwrap();
            let headstore = txn.headstore().unwrap();
            let stores = WriteStores {
                datastore: &datastore,
                systemstore: &systemstore,
                blockstore: &blockstore,
                headstore: &headstore,
                staged_downsamples: &[],
            };
            crate::docid::map::set_doc_id_mapping(&systemstore, root, 1, &id)
                .await
                .unwrap();
            insert_computed_blocks(&blockstore, &headstore, &created, None, None)
                .await
                .unwrap();
            collection
                .create_with_indexes_and_orders(
                    &datastore,
                    &doc,
                    1,
                    &index_manager,
                    Some(&created.proof_field_orders(collection.schema()).unwrap()),
                )
                .await
                .unwrap();

            let target = Target {
                collection_name: "Entry",
                collection: &collection,
                doc_short_id: 1,
                doc_id: &id,
            };
            doc.set("title", document::NormalValue::String("next".into()))
                .unwrap();
            let mut fields = ["title".to_owned()].into_iter().collect();
            let heads = DocHeadsSnapshot::load(&headstore, 1).await.unwrap();
            let prebuilt = write_local(
                &db,
                &stores,
                &target,
                &mut doc,
                &index_manager,
                &mut fields,
                &heads,
                Run::First,
                &PreparedInputMemo::default(),
                &context,
            )
            .await
            .unwrap()
            .unwrap();
            let order = prebuilt
                .proof_field_orders(collection.schema())
                .unwrap()
                .remove("title")
                .unwrap();
            let committed = write_blocks(
                &db,
                &stores,
                &target,
                &mut doc,
                &fields,
                heads,
                &context,
                None,
                Some(prebuilt),
                &[],
            )
            .await
            .unwrap();
            let block = defra_core::Block::from_dag_cbor(&committed.block).unwrap();
            assert_eq!(
                block.links.as_ref().unwrap()[0].link.hash().digest(),
                order.winner_digest.unwrap()
            );
            drop((datastore, systemstore, blockstore, headstore));
            txn.commit().await.unwrap();
            let txn = db.new_txn(true).await.unwrap();
            let datastore = txn.datastore().unwrap();
            let raw = datastore
                .get(&collection.doc_key(1))
                .await
                .unwrap()
                .unwrap();
            let fields = crdt::stored::StoredParts::decode(&raw).unwrap();
            let state = *fields
                .fields
                .values()
                .find(|field| field.name == "title")
                .unwrap();
            assert_eq!(
                crdt::field::LwwField::winner_digest(state),
                order.winner_digest.as_ref()
            );
            assert_eq!(
                state.materialize(db.crdts()),
                Some(document::NormalValue::String("next".into()))
            );
        })
        .unwrap();
    }
}

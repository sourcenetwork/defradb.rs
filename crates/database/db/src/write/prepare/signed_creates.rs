use std::sync::Arc;

use document::Document;
use query::prepared::{FirstMiss, PreparedInputMemo};
use storage::corekv::Store;

use super::{prepared_identity, resolve_inputs, PreparedCreateBlocks};
use crate::collection::Collection;

const PAGE_SIZE: usize = 32;

impl<S> crate::AutoCommitMutator<S>
where
    S: Store + 'static,
{
    pub(in crate::write) async fn prepare_remote_create_batch(
        &self,
        context: &defra_core::RequestContext,
        collection: &Collection,
        docs: Vec<Document>,
    ) -> query::error::Result<Vec<Document>> {
        let mut prepared = Vec::with_capacity(docs.len());
        for (position, doc) in docs.into_iter().enumerate() {
            if position != 0 && position.is_multiple_of(PAGE_SIZE) {
                workers::yield_now().await;
            }
            prepared.push(
                self.prepare_request_document(context, collection, doc, None)
                    .await?,
            );
        }
        self.prepare_remote_creates(context, collection, prepared)
            .await
    }

    pub(super) async fn prepare_remote_creates(
        &self,
        context: &defra_core::RequestContext,
        collection: &Collection,
        mut docs: Vec<Document>,
    ) -> query::error::Result<Vec<Document>> {
        let inputs = PreparedInputMemo::default();
        let no_owner = self.db.states_no_owner(collection.schema(), context);
        // Keep completed graphs across waves, including creates with no field blocks.
        let mut pending: Vec<_> = (0..docs.len()).collect();
        while !pending.is_empty() {
            let mut missing = FirstMiss::default();
            let mut remaining = Vec::new();
            for (position, index) in pending.into_iter().enumerate() {
                if position != 0 && position.is_multiple_of(PAGE_SIZE) {
                    workers::yield_now().await;
                }
                let doc = &mut docs[index];
                let identity =
                    prepared_identity(doc).expect("create preparation assigns an identity");
                let result = crate::block::builder::compute_document_blocks_with_inputs(
                    collection.crdts(),
                    doc,
                    collection.schema(),
                    identity,
                    context.encryption(),
                    context.signing(),
                    Some(&inputs),
                    no_owner,
                )
                .map_err(|error| {
                    error.into_query_error_in("failed to prepare signed create blocks")
                });
                if let Some(blocks) = missing.keep(result)? {
                    attach_create_blocks(doc, collection, blocks);
                } else {
                    remaining.push(index);
                }
            }
            match missing.finish(()) {
                Ok(()) => break,
                Err(query::error::QueryError::NeedsInput(request)) => {
                    inputs
                        .answer_wave(&request, |wave| {
                            resolve_inputs(&self.db, context, Some(&inputs), wave)
                        })
                        .await?;
                }
                Err(error) => return Err(error),
            }
            pending = remaining;
        }
        Ok(docs)
    }
}

pub(super) fn attach_create_blocks(
    doc: &mut Document,
    collection: &Collection,
    computed: crate::block::builder::ComputedBlocks,
) {
    let mut write = doc
        .write_preparation()
        .expect("create preparation assigns an identity")
        .as_ref()
        .clone();
    write.set_payload(Arc::new(PreparedCreateBlocks {
        schema: collection.schema_arc(),
        computed,
    }));
    doc.set_write_preparation(Arc::new(write));
}

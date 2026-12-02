//! Embeddings a committed write defers until the provider answers.

mod backlog;
mod drain;
mod record;
mod requests;
mod task;

pub use backlog::{EmbeddingBacklog, DEFAULT_PENDING_EMBEDDING_CAP};
pub(crate) use drain::drain_pending;
pub(crate) use requests::EmbeddingRequests;
#[cfg(target_arch = "wasm32")]
pub(crate) use task::run_embedding_drain;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use task::start_embedding_task;

use datastore::NamespaceView;
use defra_core::RequestContext;
use document::Document;
use rapidhash::RapidHashSet;
use storage::corekv::{OnCommit, Store};
use storage::keys::embedding_pending_log;
use tracing::warn;

use crate::collection::Collection;
use crate::database::DB;
use crate::search::embedding::{resolve_embedding_config, MissingEmbeddingConfig};

use record::PendingEmbedding;

/// Append every embedding this write deferred, then wake the drain once the
/// write commits. A provider that never answers therefore cannot fail or
/// delay the document write; once the backlog it leaves reaches the cap, new
/// async writes are refused until the drain catches up.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn owe_pending<S>(
    db: &DB<S>,
    datastore: &NamespaceView,
    collection: &Collection,
    doc: &Document,
    context: &RequestContext,
    modified_fields: &RapidHashSet<String>,
    deferred_fields: &RapidHashSet<String>,
    is_create: bool,
) -> query::error::Result<()>
where
    S: Store + 'static,
{
    if !context.async_embeddings() || collection.schema().vector_embeddings.is_empty() {
        return Ok(());
    }
    let doc_id = doc
        .id()
        .ok_or_else(|| query::error::QueryError::execution("embedding queue write has no DocID"))?
        .to_string();
    let config = db.options().embedding_config();
    let mut owed = Vec::new();
    for embedding in &collection.schema().vector_embeddings {
        if is_create {
            if doc
                .get_field_value(&embedding.field_name)
                .is_some_and(|field| field.is_dirty())
            {
                continue;
            }
        } else if !deferred_fields.contains(&embedding.field_name)
            && (modified_fields.contains(&embedding.field_name)
                || !embedding
                    .fields
                    .iter()
                    .any(|field| modified_fields.contains(field)))
        {
            continue;
        }
        let resolved = match resolve_embedding_config(embedding, &config) {
            Ok(resolved) => resolved,
            Err(MissingEmbeddingConfig::Url) => {
                warn!(
                    field = %embedding.field_name,
                    "embedding URL is empty, skipping deferred embedding generation"
                );
                continue;
            }
            Err(MissingEmbeddingConfig::Model) => {
                warn!(
                    field = %embedding.field_name,
                    "embedding model is empty, skipping deferred embedding generation"
                );
                continue;
            }
        };
        let pending = PendingEmbedding {
            collection: collection.schema().name.clone(),
            doc_id: doc_id.clone(),
            field: embedding.field_name.clone(),
            expected_vector: doc.get(&embedding.field_name).cloned(),
            provider: embedding.provider.clone(),
            url: resolved.url.to_string(),
            model: resolved.model.to_string(),
            creator: context.creator().map(str::to_owned),
            encrypt_doc: context
                .encryption()
                .is_some_and(|config| config.encrypt_doc),
            encrypt_fields: context
                .encryption()
                .map(|config| config.encrypt_fields.clone())
                .unwrap_or_default(),
            failures: 0,
            not_before_micros: 0,
        };
        owed.push(
            pending
                .encode()
                .map_err(|error| query::error::QueryError::execution(error.to_string()))?,
        );
    }
    if owed.is_empty() {
        return Ok(());
    }
    db.embedding_drains
        .backlog()
        .admit(owed.len(), db.options().async_embedding_cap())
        .map_err(|full| query::error::QueryError::EmbeddingBacklogFull { cap: full.cap })?;
    for encoded in &owed {
        datastore
            .append(&embedding_pending_log(), encoded, None)
            .await
            .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    }
    let requests = db.embedding_drains.clone();
    let count = owed.len();
    datastore
        .on_commit(OnCommit::Sync(Box::new(move || {
            requests.backlog().appended(count);
            requests.request();
        })))
        .await
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    Ok(())
}

/// What the backlog holds and did since the node opened.
pub(crate) fn backlog<S>(db: &DB<S>) -> EmbeddingBacklog
where
    S: Store,
{
    db.embedding_drains
        .backlog()
        .snapshot(db.options().async_embedding_cap())
}

/// Count the records the log holds, so the backlog starts from them.
pub(crate) async fn count_backlog<S>(db: &DB<S>) -> crate::Result<()>
where
    S: Store + 'static,
{
    let count = drain::pending_count(db).await?;
    db.embedding_drains.backlog().counted(count);
    Ok(())
}

/// Count the embeddings still waiting for a provider answer or a later retry.
pub(crate) async fn pending_count<S>(db: &DB<S>) -> crate::Result<usize>
where
    S: Store + 'static,
{
    drain::pending_count(db).await
}

/// The context a deferred embedding write runs as: the original creator when
/// one was recorded, with the encryption policy the original write carried.
pub(crate) fn replay_context(record: &PendingEmbedding) -> RequestContext {
    let context = RequestContext::default()
        .with_identity(record.creator.clone())
        .with_creator(record.creator.clone());
    if record.encrypt_doc || !record.encrypt_fields.is_empty() {
        context.with_encryption(Some(defra_core::encryption::EncryptionConfig {
            encrypt_doc: record.encrypt_doc,
            encrypt_fields: record.encrypt_fields.clone(),
        }))
    } else {
        context
    }
}

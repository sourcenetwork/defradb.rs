use std::sync::Arc;

use query::error::{QueryError, Result};
use query::prepared::PreparedInputRequest;
use storage::corekv::Store;

use crate::database::DB;
use crate::remote_inputs::{Embedding, Embeddings, EMBEDDING_BATCH_SIZE, EMBEDDING_FLIGHTS};
use crate::search::embedding::EmbeddingInput;

/// The most texts one call to the embedding service carries: as many full
/// batches as one endpoint sends at once.
const WINDOW: usize = EMBEDDING_BATCH_SIZE * EMBEDDING_FLIGHTS;

/// Every embedding of a wave through the database's embedding service, in
/// the wave's order: each text once, from the cache when it holds it.
pub(super) async fn resolve_embeddings<S>(
    db: &DB<S>,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>>
where
    S: Store + 'static,
{
    resolve_in_windows(db.remote_inputs().embeddings(), requests).await
}

/// One service call per window, each with its own deadline counted from
/// when its batches are queued, so a window never waits on that deadline
/// behind an earlier window of the same wave. The first failure ends the
/// wave: no later window starts.
async fn resolve_in_windows(
    service: &inputs::Service<Embeddings>,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>> {
    let mut answers = Vec::with_capacity(requests.len());
    for window in requests.chunks(WINDOW) {
        let keys = window
            .iter()
            .map(|request| {
                EmbeddingInput::decode(request.exact_request())
                    .map(Embedding::new)
                    .map_err(|error| QueryError::execution(format!("embedding error: {error}")))
            })
            .collect::<Result<Vec<_>>>()?;
        for vector in service.get_many(keys).await {
            let vector = vector
                .map_err(|error| QueryError::execution(format!("embedding error: {error}")))?;
            let answer = serde_json::to_vec(&*vector)
                .map_err(|error| QueryError::execution(error.to_string()))?;
            answers.push(Arc::from(answer));
        }
    }
    Ok(answers)
}

#[cfg(test)]
mod tests;

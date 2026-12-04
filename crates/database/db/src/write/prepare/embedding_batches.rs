use std::sync::Arc;

use query::error::{QueryError, Result};
use query::prepared::{PreparedInputMemo, PreparedInputRequest};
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
    resolve_in_windows(db.remote_inputs().embeddings(), None, requests).await
}

pub(super) async fn resolve_embeddings_with_memo<S>(
    db: &DB<S>,
    memo: &PreparedInputMemo,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>>
where
    S: Store + 'static,
{
    resolve_in_windows(db.remote_inputs().embeddings(), Some(memo), requests).await
}

/// One service call per window, each with its own deadline counted from
/// when its batches are queued, so a window never waits on that deadline
/// behind an earlier window of the same wave. The first failure ends the
/// wave: no later window starts.
async fn resolve_in_windows(
    service: &inputs::Service<Embeddings>,
    memo: Option<&PreparedInputMemo>,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>> {
    let mut answers = Vec::with_capacity(requests.len());
    for window in requests.chunks(WINDOW) {
        let mut window_answers = vec![None; window.len()];
        let mut keys = Vec::new();
        let mut missing = Vec::new();
        for (index, request) in window.iter().enumerate() {
            if let Some(answer) = memo.and_then(|memo| memo.get(request)) {
                window_answers[index] = Some(answer);
                continue;
            }
            let input = EmbeddingInput::decode(request.exact_request())
                .map_err(|error| QueryError::execution(format!("embedding error: {error}")))?;
            keys.push(Embedding::new(input));
            missing.push((index, *request));
        }

        let mut first_error = None;
        for ((index, request), vector) in missing.into_iter().zip(service.get_many(keys).await) {
            match vector {
                Ok(vector) => {
                    let answer = serde_json::to_vec(&*vector)
                        .map(Arc::<[u8]>::from)
                        .map_err(|error| QueryError::execution(error.to_string()))?;
                    let answer = match memo {
                        Some(memo) => memo.insert(request.clone(), answer),
                        None => answer,
                    };
                    window_answers[index] = Some(answer);
                }
                Err(error) => {
                    first_error.get_or_insert_with(|| {
                        QueryError::execution(format!("embedding error: {error}"))
                    });
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        answers.extend(window_answers.into_iter().map(|answer| {
            answer.expect("every non-failed embedding window has one answer per request")
        }));
    }
    Ok(answers)
}

#[cfg(test)]
mod tests;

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
/// the wave's order: each text once, from the memo or cache when either holds
/// it.
pub(super) async fn resolve_embeddings<S>(
    db: &DB<S>,
    memo: Option<&PreparedInputMemo>,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>>
where
    S: Store + 'static,
{
    resolve_with_retry(db.remote_inputs().embeddings(), memo, requests).await
}

/// A failed pass retries once when it answered part of the wave. The retry
/// reads those answers from `memo`, so it asks only for the requests the
/// failure left unanswered.
async fn resolve_with_retry(
    service: &inputs::Service<Embeddings>,
    memo: Option<&PreparedInputMemo>,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>> {
    let before = memo.map_or(0, PreparedInputMemo::len);
    match resolve_in_windows(service, memo, requests).await {
        Err(_)
            if memo.is_some_and(|memo| {
                memo.len() > before && requests.iter().any(|request| memo.get(request).is_none())
            }) =>
        {
            resolve_in_windows(service, memo, requests).await
        }
        result => result,
    }
}

/// One service call per window, each with its own deadline counted from
/// when its batches are queued, so a window never waits on that deadline
/// behind an earlier window of the same wave. The first failure ends the
/// wave: no later window starts. Answers that arrive before a failure stay in
/// the request memo, so [`resolve_with_retry`] and later attempts do not ask
/// for them again after the bounded service cache evicts them.
async fn resolve_in_windows(
    service: &inputs::Service<Embeddings>,
    memo: Option<&PreparedInputMemo>,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>> {
    let mut answers = Vec::with_capacity(requests.len());
    for window in requests.chunks(WINDOW) {
        let mut window_answers = vec![None; window.len()];
        let mut keys = Vec::with_capacity(window.len());
        let mut missing = Vec::with_capacity(window.len());
        for (index, request) in window.iter().enumerate() {
            if let Some(answer) = memo.and_then(|memo| memo.get(request)) {
                window_answers[index] = Some(answer);
                continue;
            }
            let input = EmbeddingInput::decode(request.exact_request())
                .map(Embedding::new)
                .map_err(|error| QueryError::execution(format!("embedding error: {error}")))?;
            keys.push(input);
            missing.push((index, *request));
        }

        let mut first_error = None;
        if !keys.is_empty() {
            for ((index, request), vector) in missing.into_iter().zip(service.get_many(keys).await)
            {
                match vector {
                    Ok(vector) => match serde_json::to_vec(&*vector) {
                        Ok(answer) => {
                            let answer = Arc::<[u8]>::from(answer);
                            window_answers[index] = Some(match memo {
                                Some(memo) => memo.insert(request.clone(), answer),
                                None => answer,
                            });
                        }
                        Err(error) => {
                            first_error
                                .get_or_insert_with(|| QueryError::execution(error.to_string()));
                        }
                    },
                    Err(error) => {
                        first_error.get_or_insert_with(|| {
                            QueryError::execution(format!("embedding error: {error}"))
                        });
                    }
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        answers.extend(window_answers.into_iter().map(|answer| {
            answer.expect("every successful embedding window has one answer per request")
        }));
    }
    Ok(answers)
}

#[cfg(test)]
mod tests;

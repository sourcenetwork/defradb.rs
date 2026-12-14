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
/// the wave's order: each text once, from the memo or the cache when either
/// holds it.
pub(super) async fn resolve_embeddings<S>(
    db: &DB<S>,
    memo: Option<&PreparedInputMemo>,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>>
where
    S: Store + 'static,
{
    resolve_in_windows(db.remote_inputs().embeddings(), memo, requests).await
}

/// Says what a wave already holds for a request, so the service is not asked
/// for it again.
trait HoldsAnswer: Fn(&PreparedInputRequest) -> Option<Arc<[u8]>> {}

impl<F> HoldsAnswer for F where F: Fn(&PreparedInputRequest) -> Option<Arc<[u8]>> + ?Sized {}

type SplitWindow<'a> = (
    Vec<Option<Arc<[u8]>>>,
    Vec<(usize, &'a PreparedInputRequest)>,
);

fn split_window<'a>(
    held: impl HoldsAnswer,
    window: &[&'a PreparedInputRequest],
) -> SplitWindow<'a> {
    let mut answers = vec![None; window.len()];
    let mut missing = Vec::with_capacity(window.len());
    for (index, request) in window.iter().enumerate() {
        match held(request) {
            Some(answer) => answers[index] = Some(answer),
            None => missing.push((index, *request)),
        }
    }
    (answers, missing)
}

/// The first failure ends the call, but the answers that arrived before it
/// are in the memo already, so the wave after this one asks only for what is
/// still missing.
async fn fill_missing<S>(
    service: &inputs::Service<S>,
    memo: Option<&PreparedInputMemo>,
    missing: Vec<(usize, &PreparedInputRequest)>,
    window_len: usize,
) -> Result<Vec<Option<Arc<[u8]>>>>
where
    S: inputs::Source<
        Key = Embedding,
        Value = Arc<[f64]>,
        Error = inputs::embeddings::EmbeddingCallError,
    >,
{
    let mut answers = vec![None; window_len];
    let keys = missing
        .iter()
        .map(|(_, request)| {
            EmbeddingInput::decode(request.exact_request())
                .map(Embedding::new)
                .map_err(|error| QueryError::execution(format!("embedding error: {error}")))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut first_error = None;
    if !keys.is_empty() {
        for ((index, request), vector) in missing.into_iter().zip(service.get_many(keys).await) {
            match vector {
                Ok(vector) => match serde_json::to_vec(&*vector) {
                    Ok(answer) => {
                        let answer = Arc::<[u8]>::from(answer);
                        answers[index] = Some(match memo {
                            Some(memo) => memo.insert(request.clone(), answer),
                            None => answer,
                        });
                    }
                    Err(error) => {
                        first_error.get_or_insert_with(|| QueryError::execution(error.to_string()));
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
    Ok(answers)
}

/// One service call per window, each with its own deadline counted from
/// when its batches are queued, so a window never waits on that deadline
/// behind an earlier window of the same wave. The first failure ends the
/// wave: no later window starts, and the answers that arrived before it stay
/// in the memo, so the wave after it asks only for the texts the memo does
/// not hold.
async fn resolve_in_windows(
    service: &inputs::Service<Embeddings>,
    memo: Option<&PreparedInputMemo>,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>> {
    resolve_with(service, memo, requests).await
}

/// [`resolve_in_windows`] over any embedding source, so its windows and their
/// memo hits are reachable without a service.
async fn resolve_with<S>(
    service: &inputs::Service<S>,
    memo: Option<&PreparedInputMemo>,
    requests: &[&PreparedInputRequest],
) -> Result<Vec<Arc<[u8]>>>
where
    S: inputs::Source<
        Key = Embedding,
        Value = Arc<[f64]>,
        Error = inputs::embeddings::EmbeddingCallError,
    >,
{
    let mut answers = Vec::with_capacity(requests.len());
    for window in requests.chunks(WINDOW) {
        let (held, missing) =
            split_window(|request| memo.and_then(|memo| memo.get(request)), window);
        let fetched = fill_missing(service, memo, missing, window.len()).await?;
        for (held, fetched) in held.into_iter().zip(fetched) {
            let answer = held.or(fetched).ok_or_else(|| {
                QueryError::execution(
                    "the embedding service answered fewer texts than it was asked for",
                )
            })?;
            answers.push(answer);
        }
    }
    Ok(answers)
}

#[cfg(test)]
mod tests;

//! Asking the model for a page's vectors, outside any transaction.

use storage::corekv::Store;

use super::pace::Pace;
use super::plan::Plan;
use crate::database::DB;

/// What asking for a page came to.
pub(super) struct Asked {
    /// The pace the next page goes at.
    pub(super) pace: Pace,
    /// Why the model gave none of the page's vectors. Then the whole target
    /// waits for its retry, so a model that is down is not asked per write.
    pub(super) down: Option<String>,
}

/// What became of the texts asked for at once.
enum Sent {
    Answered,
    /// Some got no vector.
    Some,
    /// None got one, for this reason.
    None(String),
}

/// Asks for every vector the page waits for, some texts at once. When none of
/// them gets one the asking ends: the model is down, or it refuses one text
/// of the request.
pub(super) async fn ask<S>(db: &DB<S>, plan: &mut Plan, mut pace: Pace) -> Asked
where
    S: Store + 'static,
{
    let mut items: Vec<u64> = plan.waiting.keys().copied().collect();
    pace.order(&mut items);
    let mut rest = items.as_slice();
    let mut any = false;
    while !rest.is_empty() {
        let (request, behind) = rest.split_at(pace.texts().min(rest.len()));
        rest = behind;
        let error = match send(db, plan, request).await {
            Sent::Answered => {
                any = true;
                pace = pace.answered();
                continue;
            }
            Sent::Some => {
                any = true;
                pace = pace.failed(request);
                continue;
            }
            Sent::None(error) => error,
        };
        pace = pace.failed(request);
        for item in rest {
            plan.failed.entry(*item).or_insert_with(|| error.clone());
        }
        return Asked {
            pace,
            down: (!any && items.len() > 1).then_some(error),
        };
    }
    Asked { pace, down: None }
}

/// Asks for the vectors of `request` at once, as few requests as the model's API
/// allows and several in flight.
async fn send<S>(db: &DB<S>, plan: &mut Plan, request: &[u64]) -> Sent
where
    S: Store + 'static,
{
    let keys = request
        .iter()
        .filter_map(|item| plan.waiting.get(item))
        .flat_map(|waiting| waiting.vectors.iter().map(|wanted| wanted.ask.clone()))
        .collect();
    let answers = db.remote_inputs().embeddings().get_many(keys).await;
    let mut answers = answers.into_iter();
    let mut answered = false;
    let mut error = None;
    for item in request {
        let Some(waiting) = plan.waiting.get_mut(item) else {
            continue;
        };
        for wanted in &mut waiting.vectors {
            match answers.next() {
                Some(Ok(vector)) => {
                    answered = true;
                    wanted.vector = Some(vector);
                }
                Some(Err(failure)) => {
                    let failure = crate::remote_inputs::embedding_error(failure).to_string();
                    error.get_or_insert_with(|| failure.clone());
                    plan.failed.entry(*item).or_insert(failure);
                }
                None => {}
            }
        }
    }
    match (answered, error) {
        (true, None) => Sent::Answered,
        (true, Some(_)) => Sent::Some,
        (false, Some(error)) => Sent::None(error),
        (false, None) => Sent::None("the embedding service gave no answer".to_string()),
    }
}

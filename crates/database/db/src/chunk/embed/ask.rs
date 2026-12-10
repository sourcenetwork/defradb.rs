//! Asking the model for a page's vectors, outside any transaction
//! (`proofs/tla/EmbedPage.tla`).

use inputs::embeddings::EmbeddingFailure;
use storage::corekv::Store;

use super::pace::Pace;
use super::plan::Plan;
use crate::database::DB;

/// The most requests a page lets the model refuse. The rest of it stays
/// untried, so a model that refuses everything is not asked without end.
const REFUSALS: usize = 128;

/// What asking for a page came to.
pub(super) struct Asked {
    /// The pace the next page goes at.
    pub(super) pace: Pace,
    /// Why the model answered nothing. Then the whole target waits for its
    /// retry, so a model that is down is not asked per write.
    pub(super) down: Option<EmbeddingFailure>,
}

/// What became of the texts asked for at once.
#[derive(Default)]
struct Sent {
    answered: bool,
    /// The chunks whose text the model turned down.
    refused: Vec<(u64, EmbeddingFailure)>,
    /// The chunks it did not answer for.
    unanswered: Vec<(u64, EmbeddingFailure)>,
}

/// The two parts a refused request is asked for again in.
fn halves(request: &[u64]) -> (Vec<u64>, Vec<u64>) {
    let (first, second) = request.split_at(request.len() / 2);
    (first.to_vec(), second.to_vec())
}

/// Asks for every vector the page waits for, some texts at once: the chunks that
/// never failed, oldest note first, then those that did. A request the model
/// refuses is cut in two until the refused texts are alone. One it does not
/// answer ends the asking.
pub(super) async fn ask<S>(db: &DB<S>, plan: &mut Plan, mut pace: Pace) -> Asked
where
    S: Store + 'static,
{
    let items = asking_order(plan, pace);
    let mut rest = items.as_slice();
    // What is left of refused requests, the next one last.
    let mut parts: Vec<Vec<u64>> = Vec::new();
    let mut any = false;
    let mut refusals = 0;
    loop {
        let request = match parts.pop() {
            Some(part) => part,
            None if rest.is_empty() => break,
            None => {
                let (request, behind) = rest.split_at(pace.texts().min(rest.len()));
                rest = behind;
                request.to_vec()
            }
        };
        let sent = send(db, plan, &request).await;
        // A refusal is an answer too.
        let answers = sent.answered || !sent.refused.is_empty();
        any |= answers;
        if let (false, Some((_, failure))) = (answers, sent.unanswered.first()) {
            pace = pace.down(&request);
            if !any {
                return Asked {
                    pace,
                    down: Some(*failure),
                };
            }
        }
        for (item, failure) in &sent.unanswered {
            plan.failed.insert(*item, failure.to_string());
        }
        match sent.refused.as_slice() {
            [] if !answers => {}
            [] => pace = pace.answered(),
            [(item, failure)] if request.len() == 1 => {
                refusals += 1;
                pace = pace.refused(1);
                plan.failed.insert(*item, failure.to_string());
            }
            refused => {
                refusals += 1;
                pace = pace.refused(request.len());
                let refused: Vec<u64> = refused.iter().map(|(item, _)| *item).collect();
                match refused.len() {
                    1 => parts.push(refused),
                    _ => {
                        let (first, second) = halves(&refused);
                        parts.push(second);
                        parts.push(first);
                    }
                }
            }
        }
        if !answers || refusals >= REFUSALS {
            break;
        }
    }
    plan.untried = parts.into_iter().rev().flatten().collect();
    plan.untried.extend_from_slice(rest);
    Asked { pace, down: None }
}

/// The order the page asks its chunks in: from where the pace says, with the
/// chunks that never failed ahead of those that did.
pub(super) fn asking_order(plan: &Plan, pace: Pace) -> Vec<u64> {
    let mut items = plan.order.clone();
    pace.order(&mut items);
    // A sweep can clear the skip set: fresh chunks first, so refused ones can't stop every page before them.
    items.sort_by_key(|item| plan.retried.contains(item));
    items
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
    let mut sent = Sent::default();
    for item in request {
        let Some(waiting) = plan.waiting.get_mut(item) else {
            continue;
        };
        let mut failure = None;
        for wanted in &mut waiting.vectors {
            match answers.next() {
                Some(Ok(vector)) => {
                    sent.answered = true;
                    wanted.vector = Some(vector);
                }
                Some(Err(error)) => {
                    failure.get_or_insert(crate::remote_inputs::embedding_error(error).kind);
                }
                None => {
                    failure.get_or_insert(EmbeddingFailure::Unreachable);
                }
            }
        }
        match failure {
            Some(failure) if failure.refuses_text() => sent.refused.push((*item, failure)),
            Some(failure) => sent.unanswered.push((*item, failure)),
            None => {}
        }
    }
    sent
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::embed::plan::test_plan;

    #[test]
    fn the_halves_of_a_request_are_the_request() {
        for length in 2..20 {
            let request: Vec<u64> = (0..length).collect();
            let (first, second) = halves(&request);
            assert!(!first.is_empty() && !second.is_empty());
            assert_eq!([first, second].concat(), request);
        }
    }

    /// A page asks the chunks that never failed before those that failed, and
    /// starts after the request the model did not answer.
    #[test]
    fn a_page_asks_the_chunks_that_never_failed_first() {
        let plan = test_plan(&[1, 2, 3, 4], &[1, 3]);
        assert_eq!(asking_order(&plan, Pace::default()), [2, 4, 1, 3]);

        // The pace turns [1, 2, 3, 4] to [3, 4, 1, 2] first, then the halves split.
        let after = Pace::default().down(&[1, 2]);
        assert_eq!(asking_order(&plan, after), [4, 2, 3, 1]);
    }
}

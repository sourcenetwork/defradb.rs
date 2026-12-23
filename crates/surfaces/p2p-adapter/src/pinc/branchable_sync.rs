//! When an explicit branchable collection sync succeeds: each connected
//! peer's answer to the request is classified, and the sync succeeds only
//! when at least one peer answered with its heads
//! (`proofs/tla/BranchableSyncAnswer.tla`,
//! `proofs/lean/BranchableSyncAnswer.lean`).

use futures::StreamExt;
use p2p::message::{BranchableSyncReply, BranchableSyncRequest};

/// What one connected peer did with a branchable collection sync request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PeerAnswer {
    /// It answered with this many collection heads, none when it holds no
    /// commit of the collection.
    Heads(usize),
    /// It answered with an error instead of its heads, as a rate-limited
    /// request is.
    Refused(String),
    /// The request reached it and no answer came, or the reply it sent
    /// names another request or collection.
    NoReply,
    /// The request could not be sent to it.
    NotSent,
}

/// What `reply` says about `request`. A reply that names another request
/// or another collection does not answer this one, whatever it holds.
pub(super) fn classify(request: &BranchableSyncRequest, reply: &BranchableSyncReply) -> PeerAnswer {
    if reply.message_id != request.message_id || reply.collection_id != request.collection_id {
        return PeerAnswer::NoReply;
    }
    match &reply.err_message {
        Some(reason) => PeerAnswer::Refused(reason.clone()),
        None => PeerAnswer::Heads(reply.heads.len()),
    }
}

/// Why a branchable collection sync failed. The texts start with Go's
/// `ErrTimeoutCollectionSync`, which Go returns when no peer is connected
/// and when none answered in time.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(super) enum BranchableSyncError {
    #[error("timeout while syncing branchable collection: no peer is connected")]
    NoPeerConnected,
    #[error(
        "timeout while syncing branchable collection: the request could not be sent to any of \
         the {peers} connected peers"
    )]
    NoRequestSent { peers: usize },
    #[error(
        "timeout while syncing branchable collection: no peer answered ({no_reply} did not \
         reply, {not_sent} could not be asked)"
    )]
    NoPeerAnswered { no_reply: usize, not_sent: usize },
    #[error("branchable collection sync refused by every peer that answered: {reason}")]
    Refused { reason: String },
}

/// How many peers answered each way, for a sync that succeeded.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Tally {
    /// Peers that answered with at least one head.
    pub(super) sent_heads: usize,
    /// Peers that answered with no head.
    pub(super) no_heads: usize,
    pub(super) refused: usize,
    pub(super) no_reply: usize,
    pub(super) not_sent: usize,
}

impl Tally {
    /// Whether some connected peer did not answer with its heads.
    pub(super) fn is_partial(&self) -> bool {
        self.refused + self.no_reply + self.not_sent > 0
    }
}

/// The sync's result once every connected peer's request has ended: `Ok`
/// when at least one peer answered with its heads, however many, else the
/// error naming why none did.
pub(super) fn conclude(answers: &[PeerAnswer]) -> Result<Tally, BranchableSyncError> {
    if answers.is_empty() {
        return Err(BranchableSyncError::NoPeerConnected);
    }
    let mut tally = Tally::default();
    let mut first_refusal = None;
    for answer in answers {
        match answer {
            PeerAnswer::Heads(0) => tally.no_heads += 1,
            PeerAnswer::Heads(_) => tally.sent_heads += 1,
            PeerAnswer::Refused(reason) => {
                tally.refused += 1;
                first_refusal.get_or_insert(reason);
            }
            PeerAnswer::NoReply => tally.no_reply += 1,
            PeerAnswer::NotSent => tally.not_sent += 1,
        }
    }
    if tally.sent_heads + tally.no_heads > 0 {
        return Ok(tally);
    }
    if tally.not_sent == answers.len() {
        return Err(BranchableSyncError::NoRequestSent {
            peers: answers.len(),
        });
    }
    match first_refusal {
        Some(reason) => Err(BranchableSyncError::Refused {
            reason: reason.clone(),
        }),
        None => Err(BranchableSyncError::NoPeerAnswered {
            no_reply: tally.no_reply,
            not_sent: tally.not_sent,
        }),
    }
}

/// The answers of `asks`, at most `parallel` asked at a time, in the order
/// they come: a peer that never answers holds neither the others' answers
/// nor its slot's next peer back past its own timeouts.
pub(super) async fn gather<F>(asks: impl IntoIterator<Item = F>, parallel: usize) -> Vec<PeerAnswer>
where
    F: std::future::Future<Output = PeerAnswer>,
{
    futures::stream::iter(asks)
        .buffer_unordered(parallel)
        .collect()
        .await
}

#[cfg(test)]
mod tests {
    use p2p::message::{BranchableSyncReply, BranchableSyncRequest};
    use regolith::sync::Event;

    use super::{classify, conclude, gather, BranchableSyncError, PeerAnswer, Tally};

    /// With every slot taken, a peer that answers only once a later peer was
    /// asked does not stop that peer being asked: the answers that came free
    /// their slots.
    #[test]
    fn a_slow_peer_does_not_keep_a_later_peer_from_being_asked() {
        let last_asked = Event::new();
        let slow = async {
            last_asked.wait().await;
            PeerAnswer::Heads(1)
        };
        let quick = async { PeerAnswer::Heads(0) };
        let last = async {
            last_asked.set();
            PeerAnswer::NoReply
        };
        let asks: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = PeerAnswer> + '_>>> =
            vec![Box::pin(slow), Box::pin(quick), Box::pin(last)];
        let answers = edge::testing::edge()
            .block_on(async {
                edge::testing::edge()
                    .timeout(std::time::Duration::from_secs(5), gather(asks, 2))
                    .await
            })
            .expect("the gather ran")
            .expect("the last peer was never asked while the slow one waited for it");
        assert_eq!(answers.len(), 3, "every peer answered once: {answers:?}");
        for answer in [
            PeerAnswer::Heads(0),
            PeerAnswer::NoReply,
            PeerAnswer::Heads(1),
        ] {
            assert!(
                answers.contains(&answer),
                "{answer:?} missing from {answers:?}"
            );
        }
    }

    /// A reply for another request or another collection answers nothing,
    /// even an empty one, which would otherwise read as "no heads".
    #[test]
    fn only_a_reply_to_this_request_answers_it() {
        let mut request = BranchableSyncRequest::new("bae-collection".to_string());
        request.message_id = "request-1".to_string();
        let head = vec![1, 2, 3];
        let ours = BranchableSyncReply::success("request-1", "bae-collection", vec![head.clone()]);
        assert_eq!(classify(&request, &ours), PeerAnswer::Heads(1));
        let refused = BranchableSyncReply::error("request-1", "bae-collection", "rate limited");
        assert_eq!(
            classify(&request, &refused),
            PeerAnswer::Refused("rate limited".into())
        );
        let other_request = BranchableSyncReply::success("request-2", "bae-collection", Vec::new());
        assert_eq!(classify(&request, &other_request), PeerAnswer::NoReply);
        let other_collection = BranchableSyncReply::success("request-1", "bae-other", vec![head]);
        assert_eq!(classify(&request, &other_collection), PeerAnswer::NoReply);
        // The sync those answers make fails: no peer answered this request.
        assert_eq!(
            conclude(&[
                classify(&request, &other_request),
                classify(&request, &other_collection),
            ]),
            Err(BranchableSyncError::NoPeerAnswered {
                no_reply: 2,
                not_sent: 0,
            })
        );
    }

    #[test]
    fn one_answer_with_or_without_heads_is_enough() {
        let tally = conclude(&[
            PeerAnswer::NoReply,
            PeerAnswer::Heads(0),
            PeerAnswer::NotSent,
            PeerAnswer::Refused("rate limited".into()),
        ])
        .expect("a peer answered");
        assert_eq!(
            tally,
            Tally {
                sent_heads: 0,
                no_heads: 1,
                refused: 1,
                no_reply: 1,
                not_sent: 1,
            }
        );
        assert!(tally.is_partial());
        let tally = conclude(&[PeerAnswer::Heads(3)]).expect("a peer answered");
        assert_eq!(tally.sent_heads, 1);
        assert!(!tally.is_partial());
    }

    /// A connected peer that never answers, or a send that fails to every
    /// connected peer, cannot be made in testo's in-process nodes; the
    /// decision and its text are checked here, on the answers gathered.
    #[test]
    #[mantra_macros::req_test("defra.net.sync.branchable_answered.not_sent")]
    fn a_sync_no_request_reached_says_none_was_sent() {
        let error =
            conclude(&[PeerAnswer::NotSent, PeerAnswer::NotSent]).expect_err("no peer was asked");
        assert_eq!(error, BranchableSyncError::NoRequestSent { peers: 2 });
        assert_eq!(
            error.to_string(),
            "timeout while syncing branchable collection: the request could not be sent to any \
             of the 2 connected peers"
        );
    }

    #[test]
    #[mantra_macros::req_test("defra.net.sync.branchable_answered.no_reply")]
    fn a_sync_no_peer_answered_counts_who_did_not() {
        let error =
            conclude(&[PeerAnswer::NotSent, PeerAnswer::NoReply]).expect_err("no peer answered");
        assert_eq!(
            error,
            BranchableSyncError::NoPeerAnswered {
                no_reply: 1,
                not_sent: 1,
            }
        );
        assert_eq!(
            error.to_string(),
            "timeout while syncing branchable collection: no peer answered (1 did not reply, 1 \
             could not be asked)"
        );
    }

    #[test]
    fn a_sync_no_peer_answered_names_why() {
        assert_eq!(conclude(&[]), Err(BranchableSyncError::NoPeerConnected));
        assert_eq!(
            conclude(&[
                PeerAnswer::NoReply,
                PeerAnswer::Refused("rate limited".into()),
                PeerAnswer::Refused("other".into()),
            ]),
            Err(BranchableSyncError::Refused {
                reason: "rate limited".into(),
            })
        );
    }
}

//! The answer a failed P2P operation has, over HTTP and over P2P alike.

use query::error::{AnswerKind, ErrorAnswer};

use crate::{peer, P2PError, TransportPeerId};

/// The answer to an operation Go has too: by its message, as Go's.
pub fn of_refusal(error: &P2PError) -> ErrorAnswer {
    ErrorAnswer::of_message(error.to_string())
}

/// The answer to an operation only this node has: by the kind of its failure.
pub fn of_failure(error: &P2PError) -> ErrorAnswer {
    let (kind, message) = match error {
        P2PError::Peer(cause) => return ErrorAnswer::of_message(cause.to_string()),
        P2PError::InvalidInput(message) => (AnswerKind::BadRequest, message.clone()),
        P2PError::NotFound(message) => (AnswerKind::NotFound, message.clone()),
        P2PError::Unauthorized(message) => (AnswerKind::Unauthorized, message.clone()),
        P2PError::Unsupported(message) => (AnswerKind::NotImplemented, message.clone()),
        P2PError::Transport(message) | P2PError::Internal(message) => {
            (AnswerKind::Internal, message.clone())
        }
        cause => (AnswerKind::Internal, cause.to_string()),
    };
    ErrorAnswer::new(kind, message)
}

/// The failure a refused sync answers with: the adapter's own, for
/// [`of_failure`].
pub fn sync_cause(error: P2PError) -> P2PError {
    match error {
        P2PError::Peer(cause) => match *cause {
            peer::Error::Refused(error) => error,
            other => other.into(),
        },
        error => error,
    }
}

/// The peer a request names.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "the answer a surface renders, status and body, for a request that names no peer"
    )
)]
pub fn peer_id(value: String) -> Result<TransportPeerId, ErrorAnswer> {
    TransportPeerId::new(value).map_err(|error| {
        ErrorAnswer::of_message(match error {
            P2PError::InvalidInput(message) => message,
            other => other.to_string(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// By its text this one would answer 404.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
    fn a_refused_sync_answers_by_the_kind_of_its_cause() {
        let cause = P2PError::Internal("collection not found".into());
        let refused = P2PError::from(peer::Error::Refused(cause));
        assert_eq!(of_refusal(&refused).kind, AnswerKind::NotFound);
        assert_eq!(of_failure(&sync_cause(refused)).kind, AnswerKind::Internal);
    }
}

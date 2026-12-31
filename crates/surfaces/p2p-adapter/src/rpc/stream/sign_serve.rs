//! Serves one client-signing stream: the core's session over the caller's
//! stream, bounded by the token and the session's own limit.
//!
//! `proofs/tla/P2pRpcSigning.tla` specifies it. A signature is accepted
//! only for the wave open on this stream (`Answer`, in the core's
//! `SigningWaves::answer`), the commit asks node access control again as the
//! caller (`Commit`, in the executor), and a stream that ends first cuts the
//! session (`Cut`), whichever way: the caller leaves, the token ends, the
//! session's time is up or the node stops.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use db::stream::signing::{
    current_lifetime, serve, SessionEnd, SessionStart, SignedExecution, SESSION_TIMEOUT,
};
use db::stream::Duplex;
use defra_core::signing::SigningConfig;
use defra_core::RequestContext;
use defra_pinc::{ProtocolRecvStream, ProtocolSendStream};
use futures::future::{select, Either};
use identity::Did;
use query::executor::{QueryExecutor, QueryRequest, QueryResponse};
use query::txn::WriteOutcome;
use query::{QueryLimits, TransactionHandle};

use super::ending::TOKEN_EXPIRED;
use super::sign_transport::{inbound, sink, Seen};
use super::writing::{refuse, Dropped};
use crate::rpc::frame::{Failure, FrameError};
use crate::rpc::places::Place;
use crate::rpc::serve::SHUTTING_DOWN;

/// A client-signing call that passed its checks.
pub(super) struct SignSession {
    /// The caller's, with no signer of the node's: the session adds the
    /// caller's own.
    pub(super) context: RequestContext,
    pub(super) executor: Arc<dyn QueryExecutor>,
    pub(super) terms: Terms,
}

/// What a session runs by, whatever runs its mutation.
pub(super) struct Terms {
    pub(super) caller: Did,
    /// When the caller's token ends, in seconds since the Unix epoch.
    pub(super) expiration: u64,
    pub(super) start: SessionStart,
    pub(super) limits: QueryLimits,
}

/// How a session stopped, when its own frames did not say.
enum Ended {
    /// The core's session returned.
    Session(SessionEnd),
    /// Its time ran out: the token's end, or the session's limit.
    Time,
    /// The node is stopping.
    Stopping,
}

/// Runs the session of `session` until a result is written, or until it is
/// cut, and tells the caller why when it is still there.
pub(super) async fn run(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    recv: &mut ProtocolRecvStream,
    session: SignSession,
    place: Place,
) -> Result<(), Dropped> {
    let SignSession {
        context,
        executor,
        terms,
    } = session;
    let execution =
        move |mut request: QueryRequest, signing: SigningConfig, txn: Option<TransactionHandle>| {
            request.context = context.clone().with_signing(Some(signing));
            let executor = executor.clone();
            async move {
                match txn {
                    Some(handle) => executor.execute_in_txn(request, &handle).await,
                    None => query::autocommit::execute(executor.as_ref(), request).await,
                }
            }
        };
    drive(edge, send, recv, terms, execution, Some(place)).await
}

/// Runs the core's session on the stream, with `execution` running its
/// mutation.
pub(super) async fn drive<X, Run>(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    recv: &mut ProtocolRecvStream,
    terms: Terms,
    execution: X,
    place: Option<Place>,
) -> Result<(), Dropped>
where
    X: SignedExecution<Run>,
    Run: Future<Output = QueryResponse>,
{
    let Terms {
        caller,
        expiration,
        start,
        limits,
    } = terms;
    let Some(lifetime) = current_lifetime(expiration) else {
        drop(place);
        let failure = Failure {
            outcome: Some(WriteOutcome::Aborted),
            ..Failure::new(403, TOKEN_EXPIRED)
        };
        return refuse(edge, send, failure).await;
    };
    let seen = Seen::default();
    let ended = {
        let mut transport =
            Duplex::new(sink(edge, send, &seen, place), inbound(recv, &seen, start));
        // The commit asks node access control again as the caller, so there is
        // nothing left to ask here.
        let admission = || std::future::ready(true);
        let serving = pin!(serve(
            &mut transport,
            &caller,
            expiration,
            limits,
            execution,
            admission
        ));
        let time = pin!(edge.sleep(lifetime));
        // Asked first: a sleep ends early when the runtime stops, and that is
        // the node stopping, not time running out.
        let stopping = pin!(edge.closing());
        match select(serving, select(stopping, time)).await {
            Either::Left((end, _)) => Ended::Session(end),
            Either::Right((Either::Left(_), _)) => Ended::Stopping,
            Either::Right((Either::Right(_), _)) => Ended::Time,
        }
    };
    // The work is over: a refusal is written to a caller that may read
    // nothing. The place went back with the session's frames.
    if matches!(ended, Ended::Session(SessionEnd::Reusable)) || seen.answered() {
        return Ok(());
    }
    match cut(&ended, &seen, expiration, lifetime) {
        Some(failure) => refuse(edge, send, failure).await,
        None => {
            tracing::debug!("the caller of a client-signing stream left");
            Ok(())
        }
    }
}

/// What a caller still there is told of a session that ended with no result,
/// or `None` when it left.
///
/// A session whose `lifetime` is the session's own limit is ended by that, and
/// not by the token.
fn cut(ended: &Ended, seen: &Seen, expiration: u64, lifetime: Duration) -> Option<Failure> {
    let failure = match (seen.too_large(), ended) {
        (Some((size, bound)), _) => {
            Failure::new(413, FrameError::TooLarge(size, bound).to_string())
        }
        (None, Ended::Stopping) => Failure::new(503, SHUTTING_DOWN),
        (None, Ended::Time) if lifetime >= SESSION_TIMEOUT => Failure::new(
            408,
            format!(
                "the client signing session reached its time limit of {} seconds",
                SESSION_TIMEOUT.as_secs()
            ),
        ),
        (None, Ended::Time) => Failure::new(403, TOKEN_EXPIRED),
        (None, Ended::Session(_)) if current_lifetime(expiration).is_none() => {
            Failure::new(403, TOKEN_EXPIRED)
        }
        (None, Ended::Session(_)) => return None,
    };
    Some(Failure {
        outcome: Some(seen.outcome()),
        ..failure
    })
}

#[cfg(test)]
#[path = "sign_serve_tests.rs"]
mod tests;

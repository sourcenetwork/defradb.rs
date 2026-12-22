//! Serves the streams peers open for the P2P RPC.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_pinc::{
    DefraProtocol, DefraRegistration, InboundStream, ProtocolSendStream, StreamHandler,
    MAX_STREAM_DEADLINE,
};
use futures::future::{select, Either};
use regolith::sync::{Atom, Event};
use serde_bytes::ByteBuf;

use super::dispatch::{Begun, RpcService};
use super::frame::{self, Call, Failure, FrameError, Reply, CHUNK};
use query::txn::WriteOutcome;

/// How long a call has on a node without an HTTP server.
pub const DEFAULT_CALL_DEADLINE: Duration = Duration::from_secs(300);

/// How long a node that stops waits for the calls it runs, as for its HTTP
/// requests.
const CALL_DRAIN: Duration = Duration::from_secs(30);

/// How long the calls stopped at that deadline have to let go of the core.
const CALL_STOP: Duration = Duration::from_secs(1);

/// Where the service peers' calls run on is put once it exists: the endpoint
/// starts before the core. A stream that finds none is refused, never served
/// without its checks.
#[derive(Clone)]
pub struct RpcSlot(Arc<Slot>);

struct Slot {
    service: Atom<Option<Arc<RpcService>>>,
    /// What admits the calls, so they can be drained.
    calls: edge::Scope,
    /// Set when the calls still running are stopped.
    stopped: Event,
}

impl RpcSlot {
    pub(crate) fn new(edge: &edge::Edge) -> Self {
        Self(Arc::new(Slot {
            service: Atom::new(None),
            calls: edge.scope(),
            stopped: Event::new(),
        }))
    }

    /// Serves peers with `service` from now on, and says in the log whom it
    /// serves when that is no one or everyone.
    pub async fn open(&self, service: RpcService) {
        if service.database.options().development {
            tracing::warn!(
                "development mode: the node API is served over P2P to every peer without node \
                 access control"
            );
        } else if !service.database.node_acp_enabled().await {
            tracing::warn!(
                "node access control is off: the node API is not served over P2P until it is \
                 enabled"
            );
        }
        self.0.service.store(Some(Arc::new(service)));
    }

    /// Serves no further call, and lets go of the core.
    pub(crate) fn close(&self) {
        self.0.calls.close();
        self.0.service.store(None);
    }

    /// Serves no further call, and waits for those running, then stops them.
    pub(crate) async fn drain(&self) {
        self.drain_within(CALL_DRAIN).await;
    }

    async fn drain_within(&self, within: Duration) {
        self.close();
        let drained = self.0.calls.drain(within).await;
        if !drained.is_complete() {
            tracing::warn!(
                remaining = drained.remaining,
                "peers' calls still running at the shutdown deadline are stopped"
            );
            self.0.stopped.set();
            self.0.calls.drain(CALL_STOP).await;
        }
    }

    /// Runs `call` to its end, or until the node stops it.
    async fn unless_stopped<F>(&self, call: F)
    where
        F: Future<Output = ()>,
    {
        if let Either::Left(_) = select(pin!(self.0.stopped.wait()), pin!(call)).await {
            tracing::debug!("a peer's call was stopped with the node");
        }
    }
}

/// How long a call has on a node whose HTTP requests have `http_timeout`:
/// zero, which means none there, is the longest a stream may last.
pub fn call_deadline(http_timeout: Option<Duration>) -> Duration {
    match http_timeout {
        None => DEFAULT_CALL_DEADLINE,
        Some(timeout) if timeout.is_zero() => MAX_STREAM_DEADLINE,
        Some(timeout) => timeout.min(MAX_STREAM_DEADLINE),
    }
}

/// The registration of the call protocol, served by what `slot` holds.
pub(crate) fn registrations(slot: &RpcSlot, deadline: Duration) -> Vec<DefraRegistration> {
    vec![DefraRegistration {
        protocol: DefraProtocol::Rpc,
        deadline,
        handler: Arc::new(Calls(slot.clone())),
    }]
}

struct Calls(RpcSlot);

#[async_trait]
impl StreamHandler for Calls {
    async fn handle(&self, stream: &mut InboundStream) {
        let slot = &self.0 .0;
        let running = slot.calls.edge().hold();
        let service = slot.service.load().clone();
        let (Some(_running), Some(service)) = (running, service) else {
            let failure = unavailable(slot.calls.edge().is_closed(), &stream.request);
            stream.request.release();
            let _ = write_result(&mut stream.send, Err(failure)).await;
            return;
        };
        self.0.unless_stopped(serve(&service, stream)).await;
    }
}

/// The answer of a node that has no core to run the call on, which nothing ran.
fn unavailable(stopping: bool, body: &[u8]) -> Failure {
    let text = match stopping {
        true => "node is shutting down",
        false => "node is starting",
    };
    let wrote = Call::decode(body).is_ok_and(|call| call.operation.may_write());
    Failure {
        outcome: wrote.then_some(WriteOutcome::Aborted),
        ..Failure::new(503, text)
    }
}

async fn serve(service: &RpcService, stream: &mut InboundStream) {
    // The request keeps its room in the inbound budget while what it
    // decoded to is in use.
    let result = service.answer(&stream.peer, &stream.request).await;
    stream.request.release();
    let (result, begun) = match result {
        Ok(answer) => (Ok(answer.body), answer.begun),
        Err(failure) => (Err(failure), None),
    };
    match write_result(&mut stream.send, result).await {
        Ok(()) => begun.into_iter().for_each(Begun::told),
        Err(error) => {
            tracing::debug!(peer_id = %stream.peer, %error, "a P2P RPC answer was not delivered");
        }
    }
}

/// Writes a whole answer and ends the stream. A result too large for one piece
/// is sent in several, and only its end makes it whole.
async fn write_result(
    send: &mut ProtocolSendStream,
    result: Result<Vec<u8>, Failure>,
) -> Result<(), FrameError> {
    match result {
        Err(failure) => frame::write(send, &Reply::Error(failure)).await?,
        Ok(body) if body.len() <= CHUNK => {
            frame::write(send, &Reply::Ok(ByteBuf::from(body))).await?
        }
        Ok(body) => {
            for chunk in body.chunks(CHUNK) {
                frame::write(send, &Reply::Chunk(ByteBuf::from(chunk))).await?;
            }
            frame::write(send, &Reply::End).await?;
        }
    }
    Ok(send.finish().await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
    fn a_node_that_stops_ends_the_calls_still_running() {
        let edge = edge::testing::edge();
        let slot = RpcSlot::new(&edge);
        let running = slot.clone();
        let held = slot.0.calls.edge().hold().unwrap();
        let call = edge.spawn(async move {
            let _held = held;
            running.unless_stopped(std::future::pending()).await;
        });
        edge.block_on(async {
            slot.drain_within(Duration::from_millis(1)).await;
            call.await.unwrap();
            assert!(slot.0.calls.drain(Duration::ZERO).await.is_complete());
        })
        .unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
    fn a_call_has_the_http_timeout_within_a_day() {
        let minute = Duration::from_secs(60);
        for (http, deadline) in [
            (None, Duration::from_secs(300)),
            (Some(minute), minute),
            (Some(Duration::ZERO), Duration::from_secs(24 * 60 * 60)),
            (Some(Duration::MAX), Duration::from_secs(24 * 60 * 60)),
        ] {
            assert_eq!(call_deadline(http), deadline, "{http:?}");
        }
    }
}

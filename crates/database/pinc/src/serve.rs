//! The streams a peer opens: read under admission, then answered here or
//! handed to the engine with a token for the reply.

use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::FutureExt;
use pinc::{Connection, Hosted, NodeId, RecvStream, SendStream};
use tracing::{debug, warn};

use p2p::error::{Error, Result};
use p2p::message::Message;
use p2p::transport::{PeerId, TransportEvent};

use super::addr::node_to_peer_id;
use super::command::ReplyBody;
use super::endpoint::MAX_TOPIC_MESSAGE;
use super::endpoint::{Node, REPLY_DEADLINE};
use super::inbound_budget::{InboundLease, PeerShare};
use super::local_link::LinkAddr;
use super::protocol_stream::{bridge, HANDLER_SEND_AHEAD};
use super::seen_addr::{lasting, named_by, AddrSource};
use super::services::{self, Service};
use super::stream_protocols::{InboundStream, ProtocolRequest, ProtocolStreamLease, Registered};
use super::token::PincResponseToken;
use super::topics::DirectTopicMessage;
use super::wire;

/// Stream reset codes.
pub const RESET_UNKNOWN_SERVICE: u64 = 2;
pub const RESET_MESSAGE_TOO_LARGE: u64 = 3;
pub const RESET_BUSY: u64 = 4;
pub const RESET_STALLED: u64 = 5;
/// The engine dropped its token without replying.
pub const RESET_DROPPED: u64 = 7;

/// How long a reply may take to write before its stream is reset.
const REPLY_WRITE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// Refuse a stream with `code` on both halves. Stopping the receive half alone
/// can look to the sender like a clean end once a small body arrived; the
/// reset on the send half is what tells it the message was not served.
async fn refuse<H>(send: &mut SendStream<H>, recv: &mut RecvStream<H>, code: u64)
where
    H: Hosted,
{
    recv.stop(code).await;
    send.reset(code).await;
}

impl<H> Node<H>
where
    H: Hosted + 'static,
{
    /// Serve every stream `peer` opens on `connection` until it ends, then
    /// forget the connection.
    pub(super) async fn serve_connection(self: Rc<Self>, connection: Connection<H>, serial: u64) {
        let peer = connection.remote();
        let share = self.budget.peer_share(peer);
        // The tag is read in the stream's own task, not here, so a peer that
        // stalls before writing one cannot hold up its other streams.
        while let Ok((send, recv)) = connection.accept_bi().await {
            let server = Rc::clone(&self);
            let share = Arc::clone(&share);
            let conn = connection.clone();
            // The streams stay with this loop until the task runs, so a task
            // with no room can refuse them: dropped, they would end as a clean
            // finish and the sender would take the message as served.
            let streams = Rc::new(Cell::new(Some((send, recv))));
            let task_streams = Rc::clone(&streams);
            let spawned = self.spawn_inline(async move {
                if let Some((send, recv)) = task_streams.take() {
                    server.serve_stream(conn, serial, &share, send, recv).await;
                }
            });
            if spawned.is_none() {
                debug!(peer_id = %node_to_peer_id(&peer), "pinc stream refused: no room for its task");
                if let Some((mut send, mut recv)) = streams.take() {
                    refuse(&mut send, &mut recv, RESET_BUSY).await;
                }
            }
        }
        debug!(peer_id = %node_to_peer_id(&peer), serial, "pinc connection ended");
        // The peer ran `DisconnectPeers`: this node keeps it quiet, so its
        // own discovery never dials it back. A drop or any other close
        // carries another code and quiets nothing, and nor does the close of
        // a link the peer has since replaced by dialing back in.
        if super::endpoint::hung_up_on(&connection) && !self.has_newer_link(&peer, serial) {
            let quieted = self.gate.quiet(peer);
            if quieted.added {
                self.ep.admission_changed(&peer);
            }
            if let Some(evicted) = quieted.evicted {
                self.ep.admission_changed(&evicted);
            }
        }
        self.disconnected(&peer, serial).await;
    }

    async fn serve_stream(
        self: Rc<Self>,
        connection: Connection<H>,
        serial: u64,
        share: &Arc<PeerShare>,
        mut send: SendStream<H>,
        mut recv: RecvStream<H>,
    ) {
        let peer = connection.remote();
        let peer_id = node_to_peer_id(&peer);
        let idle = self.budget.deadlines().idle;
        let tag = match p2p::rt::time::timeout(idle, pinc::read_tag(&mut recv)).await {
            Ok(Ok(tag)) => tag,
            Ok(Err(error)) => {
                debug!(%peer_id, %error, "unreadable pinc stream tag");
                refuse(&mut send, &mut recv, RESET_UNKNOWN_SERVICE).await;
                return;
            }
            Err(_) => {
                refuse(&mut send, &mut recv, RESET_STALLED).await;
                return;
            }
        };
        let protocols = self.stream_protocols.clone();
        let defra = services::lookup(&tag);
        let embedder = protocols.get(&tag);
        let service = match (defra, embedder) {
            (Some(service), _) => service,
            (None, Some(registered)) => &registered.service,
            (None, None) => {
                debug!(%peer_id, tag = %String::from_utf8_lossy(&tag), "unknown pinc stream tag");
                refuse(&mut send, &mut recv, RESET_UNKNOWN_SERVICE).await;
                return;
            }
        };
        let stream_lease = match (defra, embedder) {
            (None, Some(registered)) => match registered.acquire_stream(&peer_id) {
                Some(lease) => Some(lease),
                None => {
                    debug!(
                        %peer_id,
                        tag = %String::from_utf8_lossy(&tag),
                        "stream protocol per-peer stream limit reached"
                    );
                    refuse(&mut send, &mut recv, RESET_BUSY).await;
                    return;
                }
            },
            _ => None,
        };
        let Some((payload, lease)) = self
            .admit(&peer_id, share, service, &mut send, &mut recv)
            .await
        else {
            return;
        };
        // The reply leaves at the class of its request.
        let _ = send.set_urgency(service.priority.urgency()).await;
        match (defra, embedder) {
            (Some(service), _) => {
                if let Err(error) = self
                    .dispatch(service, &peer, &peer_id, serial, send, payload, lease)
                    .await
                {
                    debug!(%peer_id, tag = %String::from_utf8_lossy(service.tag), %error, "pinc stream error");
                }
            }
            (None, Some(registered)) => {
                serve_protocol(
                    registered,
                    &self.edge,
                    &connection,
                    node_to_peer_id(&self.ep.id()),
                    peer_id,
                    send,
                    recv,
                    payload,
                    lease,
                    stream_lease,
                )
                .await;
            }
            (None, None) => {}
        }
    }

    /// Read a stream's length, then wait for room for its body. Stops the
    /// stream instead when the message is too large for its service, or no
    /// room frees up in time.
    async fn admit(
        &self,
        peer_id: &PeerId,
        share: &Arc<PeerShare>,
        service: &Service,
        send: &mut SendStream<H>,
        recv: &mut RecvStream<H>,
    ) -> Option<(Vec<u8>, InboundLease)> {
        let deadlines = self.budget.deadlines();
        // A peer that sends a tag and stops before the whole length holds a
        // task slot; the length read gets the same idle deadline as the tag.
        let len = match p2p::rt::time::timeout(deadlines.idle, wire::read_length(recv)).await {
            Ok(Ok(len)) => len,
            Ok(Err(error)) => {
                debug!(%peer_id, %error, "unreadable message length");
                return None;
            }
            Err(_) => {
                refuse(send, recv, RESET_STALLED).await;
                return None;
            }
        };
        if len > service.max_message {
            self.budget.record_oversized(service.priority);
            refuse(send, recv, RESET_MESSAGE_TOO_LARGE).await;
            return None;
        }
        let Ok(lease) = self
            .budget
            .admit(share, service.priority, len, deadlines.admit)
            .await
        else {
            refuse(send, recv, RESET_BUSY).await;
            return None;
        };
        let payload = p2p::rt::time::timeout(
            deadlines.body(len),
            wire::read_body_until_idle(recv, len, deadlines.idle),
        )
        .await
        .unwrap_or(Ok(None))
        .inspect_err(|e| debug!(%peer_id, error = %e, "unreadable message body"))
        .ok()?;
        let Some(payload) = payload else {
            drop(lease);
            refuse(send, recv, RESET_STALLED).await;
            return None;
        };
        Some((payload, lease))
    }

    /// Hold `send` for the engine's reply under a fresh token, or refuse the
    /// stream busy when too many replies are owed.
    async fn token(&self, send: SendStream<H>, serial: u64) -> Option<PincResponseToken> {
        match self
            .replies
            .issue(send, serial, Instant::now() + REPLY_DEADLINE)
        {
            Ok(id) => Some(PincResponseToken::new(id, self.commands.clone())),
            Err(mut send) => {
                warn!("pinc reply table is full; refusing the request busy");
                send.reset(RESET_BUSY).await;
                None
            }
        }
    }

    async fn emit(&self, event: TransportEvent<PincResponseToken>, lease: InboundLease) {
        let kind = event.kind();
        if self
            .events
            .send_leased(event, Box::new(lease))
            .await
            .is_err()
        {
            warn!(kind, "Event channel closed, cannot emit a pinc request");
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch(
        self: &Rc<Self>,
        service: &'static Service,
        peer: &NodeId,
        peer_id: &PeerId,
        serial: u64,
        mut send: SendStream<H>,
        payload: Vec<u8>,
        lease: InboundLease,
    ) -> Result<()> {
        match service.tag {
            services::STREAM_IDENTITY => {
                let request: p2p::message::IdentityRequest = wire::decode(payload)?;
                let response = self.identity_response(&request, peer_id);
                write_reply(send, ReplyBody::Framed(wire::encode(&response)?)).await?;
            }
            services::STREAM_RECORD => {
                self.keep_seen_address(peer, serial, &payload).await;
                self.directory.insert(*peer, payload);
                drop(lease);
                let _ = send.finish().await;
            }
            services::STREAM_PEERS => {
                let learned = self.learn_peers(peer, &payload);
                drop(lease);
                let _ = send.finish().await;
                learned?;
            }
            services::STREAM_PUSHLOG => {
                let request = wire::decode(payload)?;
                if let Some(token) = self.token(send, serial).await {
                    self.emit(
                        TransportEvent::PushLogRequest {
                            peer_id: peer_id.clone(),
                            request,
                            token,
                        },
                        lease,
                    )
                    .await;
                }
            }
            services::STREAM_GOSSIP => {
                let message: DirectTopicMessage = wire::decode(payload)?;
                if message.payload.len() > MAX_TOPIC_MESSAGE {
                    self.budget.record_oversized(service.priority);
                    send.reset(RESET_MESSAGE_TOO_LARGE).await;
                    return Ok(());
                }
                let event = self
                    .subscribed
                    .borrow()
                    .contains(message.topic.as_str())
                    .then(|| self.delivery(message.topic, *peer, peer, message.payload))
                    .flatten();
                let _ = send.finish().await;
                match event {
                    Some(event) => self.emit(event, lease).await,
                    None => drop(lease),
                }
            }
            services::STREAM_TWOSTREAM => {
                let request = wire::decode(payload)?;
                if let Some(token) = self.token(send, serial).await {
                    self.emit(
                        TransportEvent::TwoStreamRequest {
                            peer_id: peer_id.clone(),
                            request,
                            token: Some(token),
                            is_explicit_replicator: false,
                            explicit_replay_authorization: None,
                        },
                        lease,
                    )
                    .await;
                }
            }
            services::STREAM_DOCSYNC => {
                let request = wire::decode(payload)?;
                if let Some(token) = self.token(send, serial).await {
                    self.emit(
                        TransportEvent::DocSyncRequest {
                            peer_id: peer_id.clone(),
                            request,
                            token: Some(token),
                        },
                        lease,
                    )
                    .await;
                }
            }
            services::STREAM_BRANCHABLE => {
                let request = wire::decode(payload)?;
                if let Some(token) = self.token(send, serial).await {
                    self.emit(
                        TransportEvent::BranchableSyncRequest {
                            peer_id: peer_id.clone(),
                            request,
                            token: Some(token),
                        },
                        lease,
                    )
                    .await;
                }
            }
            services::STREAM_CAR => {
                let request = wire::decode(payload)?;
                if let Some(token) = self.token(send, serial).await {
                    self.emit(
                        TransportEvent::CarFetchRequest {
                            peer_id: peer_id.clone(),
                            request,
                            token: Some(token),
                        },
                        lease,
                    )
                    .await;
                }
            }
            services::STREAM_SE => {
                let mut request: p2p::message::PushSEArtifactsRequest = wire::decode(&payload)?;
                verify_signed_sender(peer_id, &mut request)?;
                drop(request);
                // The sender waits for this end before it lets go.
                let _ = send.finish().await;
                self.emit(
                    TransportEvent::SEArtifactsReceived {
                        peer_id: peer_id.clone(),
                        data: payload,
                    },
                    lease,
                )
                .await;
            }
            services::STREAM_SE_QUERY => {
                let mut request: p2p::message::QuerySEArtifactsRequest = wire::decode(payload)?;
                verify_signed_sender(peer_id, &mut request)?;
                if let Some(token) = self.token(send, serial).await {
                    self.emit(
                        TransportEvent::SEQueryRequest {
                            peer_id: peer_id.clone(),
                            request,
                            token: Some(token),
                        },
                        lease,
                    )
                    .await;
                }
            }
            services::STREAM_MANAGE => {
                let mut request: p2p::message::ManageRequest = wire::decode(payload)?;
                verify_signed_sender(peer_id, &mut request)?;
                if let Some(token) = self.token(send, serial).await {
                    self.emit(
                        TransportEvent::ManageRequest {
                            peer_id: peer_id.clone(),
                            request,
                            token: Some(token),
                        },
                        lease,
                    )
                    .await;
                }
            }
            services::STREAM_MANAGE_QUERY => {
                let mut request: p2p::message::ManageQueryRequest = wire::decode(payload)?;
                verify_signed_sender(peer_id, &mut request)?;
                if let Some(token) = self.token(send, serial).await {
                    self.emit(
                        TransportEvent::ManageQueryRequest {
                            peer_id: peer_id.clone(),
                            request,
                            token: Some(token),
                        },
                        lease,
                    )
                    .await;
                }
            }
            _ => {
                send.reset(RESET_UNKNOWN_SERVICE).await;
            }
        }
        Ok(())
    }

    fn identity_response(
        &self,
        request: &p2p::message::IdentityRequest,
        peer_id: &PeerId,
    ) -> p2p::message::IdentityResponse {
        if request.peer_id != peer_id.as_str() {
            return p2p::message::IdentityResponse::error(
                &request.message_id,
                "identity request peer did not match authenticated endpoint",
            );
        }
        let Some(node_identity) = self.identity.as_deref() else {
            return p2p::message::IdentityResponse::identity_unconfigured(&request.message_id);
        };
        match identity::new_token_with_format(
            node_identity,
            std::time::Duration::from_secs(60 * 60 * 24),
            Some(peer_id.to_string()),
            None,
            identity::TokenFormat::FullKey,
        ) {
            Ok(token) => p2p::message::IdentityResponse::success(&request.message_id, token),
            Err(error) => p2p::message::IdentityResponse::error(
                &request.message_id,
                &format!("failed to generate identity token: {error}"),
            ),
        }
    }

    /// Keep the address `peer` was seen at, once its record verifies: a port the
    /// record does not name is a spare one it is not reached at.
    pub(super) async fn keep_seen_address(&self, peer: &NodeId, serial: u64, record: &[u8]) {
        let connection = {
            let peers = self.peers.borrow();
            let found = peers
                .get(peer)
                .and_then(|links| links.iter().find(|link| link.serial == serial))
                .filter(|link| link.source == AddrSource::Seen)
                .map(|link| link.connection.clone());
            found
        };
        let Some(connection) = connection else {
            return;
        };
        let Some(remote) = connection
            .stats()
            .await
            .ok()
            .and_then(|stats| stats.route)
            .map(|(_, remote)| remote)
            .filter(|remote| !LinkAddr::is_link(remote))
        else {
            return;
        };
        let named = named_by(record, peer);
        if named.is_empty() {
            return;
        }
        if let Some(addr) = lasting(remote, &named) {
            self.ep.add_address(*peer, addr);
            self.ports
                .remember(&node_to_peer_id(peer).to_string(), addr);
        }
    }

    /// Give the peer on `connection` this node's signed record, so it can dial
    /// this node by id later.
    pub(super) async fn send_record(&self, connection: &Connection<H>) {
        let record = match self.settled_record().await {
            Ok(record) => record,
            Err(error) => {
                debug!(%error, "pinc record could not be signed");
                return;
            }
        };
        let sent = async {
            let (mut send, mut recv) = connection
                .open_bi_tagged(services::STREAM_RECORD)
                .await
                .map_err(|e| wire::pinc_error("open record stream", e))?;
            send.set_urgency(services::urgency_of(services::STREAM_RECORD))
                .await
                .map_err(|e| wire::pinc_error("record urgency", e))?;
            wire::write_payload(&mut send, &record).await?;
            send.finish()
                .await
                .map_err(|e| wire::pinc_error("finish record", e))?;
            let _ = p2p::rt::time::timeout(std::time::Duration::from_secs(5), recv.read_to_end(16))
                .await;
            Ok::<_, Error>(())
        };
        if let Err(error) = sent.await {
            debug!(%error, "pinc record not delivered");
        }
    }

    /// This node's signed record, once pinc's relay client has settled on a
    /// relay, or `RECORD_SETTLE_DEADLINE` passes: a node with hubs cannot sign
    /// its record until the client has classified its reach and settled, and
    /// pinc refuses the call as busy until then, asking the caller to try
    /// shortly.
    async fn settled_record(&self) -> pinc::Result<Vec<u8>> {
        let end = Instant::now() + RECORD_SETTLE_DEADLINE;
        let mut wait = std::time::Duration::from_millis(1);
        loop {
            match self.ep.signed_record().await {
                Err(error) if error.kind() == pinc::ErrorKind::Busy && Instant::now() < end => {
                    p2p::rt::time::sleep(wait).await;
                    wait = (wait * 2).min(RECORD_RETRY_MAX);
                }
                done => return done,
            }
        }
    }
}

/// How long a record call waits for pinc's relay client to settle on a relay.
const RECORD_SETTLE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);
/// The longest pause between two record calls pinc refused as busy.
const RECORD_RETRY_MAX: std::time::Duration = std::time::Duration::from_millis(100);

/// Serve one embedder protocol stream: its handler runs on a separate edge task
/// until it returns, the protocol's deadline passes, or the connection closes,
/// whichever comes first. The pumps stay here. At the deadline or on a closed
/// connection the pumps stop the upload half with `RESET_CANCELLED`, then reset
/// the reply half, even under a handler stuck in synchronous code, so an opener
/// that sees the reset has seen the stop and never mistakes a cut-short reply
/// for a whole one; the handler task is stopped at its next `.await`. A handler
/// that returns stops the receive half with `STOP_HANDLED`, the one stop an
/// opener's finish reads as a success.
#[allow(clippy::too_many_arguments)]
async fn serve_protocol<H>(
    registered: &Registered,
    edge: &edge::Edge,
    connection: &Connection<H>,
    local: PeerId,
    peer: PeerId,
    send: SendStream<H>,
    recv: RecvStream<H>,
    request: Vec<u8>,
    lease: InboundLease,
    stream_lease: Option<ProtocolStreamLease>,
) where
    H: Hosted,
{
    let deadline = registered.protocol.deadline;
    let (send, recv, pump_send, pump_recv, cancel) = bridge(send, recv, HANDLER_SEND_AHEAD);
    let mut stream = InboundStream {
        local,
        peer: peer.clone(),
        request: ProtocolRequest::new(request, lease, stream_lease),
        deadline: Instant::now() + deadline,
        send,
        recv,
    };
    let handler = Arc::clone(&registered.handler);
    let tag = registered.protocol.tag;
    let label = std::str::from_utf8(tag).unwrap_or("<non-utf8 tag>");
    // The protocol's deadline, raced below, bounds the handler; the edge's own
    // completion deadline would cut it sooner.
    let task = edge.spawn(async move {
        HandlerHold::new(label, handler.handle(&mut stream)).await;
        let InboundStream { send, recv, .. } = stream;
        recv.handled();
        drop(send);
    });
    let mut handler_task = HandlerTask(Box::pin(task.within(Duration::MAX)));
    let pumps = Box::pin(async move {
        futures::future::join(pump_send, pump_recv).await;
    });
    let handling = async {
        let cancelled = futures::select_biased! {
            _ = connection.closed().fuse() => true,
            _ = edge.sleep(deadline).fuse() => true,
            result = (&mut handler_task).fuse() => {
                log_handler_result(&peer, label, result);
                false
            }
        };
        if cancelled {
            cancel.fire();
            handler_task.abort();
            if let Err(error) = (&mut handler_task).await {
                debug!(%peer, tag = label, %error, "embedder stream handler stopped");
            }
        }
    };
    futures::join!(handling, pumps);
}

/// A handler's edge task, stopped when it is dropped. Shutdown drops the
/// serve future that owns it, and a dropped edge task would otherwise run on
/// detached, holding its stream's room.
struct HandlerTask(std::pin::Pin<Box<edge::Task<()>>>);

impl HandlerTask {
    fn abort(&self) {
        self.0.as_ref().get_ref().abort();
    }
}

impl Future for HandlerTask {
    type Output = std::result::Result<(), edge::EdgeError>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        self.0.as_mut().poll(cx)
    }
}

impl Drop for HandlerTask {
    fn drop(&mut self) {
        self.abort();
    }
}

/// Warn when one handler poll runs longer than this without yielding.
const HANDLER_HOLD_WARN: Duration = Duration::from_millis(10);

/// A handler future whose synchronous work in each poll is measured. One poll
/// ends whenever the handler reaches an `.await` that is still pending, so the
/// recorded duration is the time that handler held a runtime thread. The
/// first long poll of a stream is logged; the histogram records them all.
struct HandlerHold<F> {
    future: std::pin::Pin<Box<F>>,
    protocol: &'static str,
    warned: bool,
}

impl<F> HandlerHold<F> {
    fn new(protocol: &'static str, future: F) -> Self {
        Self {
            future: Box::pin(future),
            protocol,
            warned: false,
        }
    }
}

impl<F> Future for HandlerHold<F>
where
    F: Future,
{
    type Output = F::Output;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let this = self.get_mut();
        let started = Instant::now();
        let polled = this.future.as_mut().poll(cx);
        let held = started.elapsed();
        telemetry::record_embedder_handler_hold(this.protocol, held);
        if held >= HANDLER_HOLD_WARN && !this.warned {
            this.warned = true;
            warn!(
                protocol = this.protocol,
                held_micros = held.as_micros(),
                "embedder stream handler held its thread without yielding"
            );
        }
        polled
    }
}

/// A handler that ended on its own logs only a failure. One stopped or never
/// started because the node is shutting down is ordinary, so it logs at debug.
fn log_handler_result(peer: &PeerId, tag: &str, result: std::result::Result<(), edge::EdgeError>) {
    match result {
        Ok(()) => {}
        Err(error @ (edge::EdgeError::Closed | edge::EdgeError::Cancelled)) => {
            debug!(%peer, tag, %error, "embedder stream handler did not run to its end");
        }
        Err(error) => {
            warn!(%peer, tag, %error, "embedder stream handler ended with an error");
        }
    }
}

/// Write `body` on `send` and end the stream. A requester that stops reading
/// gets the stream reset once the write deadline passes.
pub(super) async fn write_reply<H>(mut send: SendStream<H>, body: ReplyBody) -> Result<()>
where
    H: Hosted,
{
    let written = p2p::rt::time::timeout(REPLY_WRITE_DEADLINE, async {
        match &body {
            ReplyBody::Framed(payload) => wire::write_payload(&mut send, payload).await,
            ReplyBody::Raw(bytes) => send
                .write_all(bytes)
                .await
                .map_err(|e| wire::pinc_error("write CAR", e)),
        }
    })
    .await;
    let Ok(written) = written else {
        send.reset(RESET_STALLED).await;
        return Err(Error::ResponseTimeout);
    };
    written.map_err(|error| Error::ResponseSend(error.to_string()))?;
    send.finish()
        .await
        .map_err(|e| Error::ResponseSend(format!("finish reply: {e}")))
}

/// A signed message whose signature verifies under its own public key, and
/// whose signer is the peer pinc authenticated.
///
/// The signed bytes are the message's CBOR with no signature, as Go and
/// `p2p::signing` sign it, so the signature is lifted out for the encode and
/// put back after: no copy of the message is made.
pub(super) fn verify_signed_sender<M>(peer_id: &PeerId, msg: &mut M) -> Result<()>
where
    M: Message + serde::Serialize,
{
    if msg.sender_id() != peer_id.as_str() {
        return Err(Error::Transport(format!(
            "transport peer {peer_id} did not match signed sender {}",
            msg.sender_id()
        )));
    }
    let signature = msg.signature().ok_or(Error::MissingSignature)?.to_vec();
    let pubkey = msg.pubkey().to_vec();
    let node = pinc::node_from_str(peer_id.as_str()).map_err(|_| Error::PubkeyPeerIdMismatch)?;
    if !node.matches(node.alg, &pubkey) {
        return Err(Error::PubkeyPeerIdMismatch);
    }
    msg.set_signature(None);
    let bytes = defra_core::cbor::to_vec(&*msg);
    msg.set_signature(Some(signature.clone()));
    let bytes = bytes.map_err(|e| Error::CborSerialization(e.to_string()))?;
    pinc_crypto::identity::verify_node(&node, &pubkey, &bytes, &signature).map_err(|error| {
        match error {
            pinc_crypto::CryptoError::NodeIdMismatch => Error::PubkeyPeerIdMismatch,
            pinc_crypto::CryptoError::InvalidLength => Error::InvalidSignature,
            pinc_crypto::CryptoError::InvalidPublicKey => Error::PublicKeyDecode(error.to_string()),
            _ => Error::InvalidSignature,
        }
    })
}

#[cfg(test)]
mod signed_sender_tests {
    use ed25519_dalek::Signer as _;
    use p2p::message::{Message, PushLogRequest};
    use p2p::transport::PeerId;
    use pinc_crypto::{IdentityAlg, Keypair};

    use super::verify_signed_sender;
    use p2p::error::Error;

    /// A PushLog request signed as `p2p::signing` signs it, and its signer.
    fn signed() -> (PeerId, PushLogRequest) {
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let pubkey = key.verifying_key().to_bytes();
        let peer = PeerId::new(hex::encode(pubkey));
        let mut msg = PushLogRequest::new(
            "doc".into(),
            bytes::Bytes::from_static(&[1, 2, 3]),
            "collection".into(),
            "creator".into(),
            bytes::Bytes::from_static(b"block"),
        );
        msg.set_message_id("1".into());
        msg.set_version(p2p::MESSAGE_VERSION.to_string());
        msg.set_sender_id(peer.as_str().to_owned());
        msg.set_pubkey(pubkey.to_vec());
        msg.set_signature(None);
        let bytes = defra_core::cbor::to_vec(&msg).unwrap();
        msg.set_signature(Some(key.sign(&bytes).to_bytes().to_vec()));
        (peer, msg)
    }

    #[test]
    fn a_signed_message_verifies_and_keeps_its_signature() {
        let (peer, mut msg) = signed();
        let before = msg.signature().map(<[u8]>::to_vec);
        verify_signed_sender(&peer, &mut msg).unwrap();
        assert_eq!(msg.signature().map(<[u8]>::to_vec), before);
        verify_signed_sender(&peer, &mut msg).unwrap();
    }

    #[test]
    fn a_tampered_body_fails_the_signature() {
        let (peer, mut msg) = signed();
        msg.set_message_id("2".into());
        assert!(matches!(
            verify_signed_sender(&peer, &mut msg),
            Err(Error::InvalidSignature)
        ));
    }

    #[test]
    fn a_pubkey_that_is_not_the_peer_is_refused() {
        let (peer, mut msg) = signed();
        let mut other = msg.pubkey().to_vec();
        other[0] ^= 1;
        msg.set_pubkey(other);
        assert!(matches!(
            verify_signed_sender(&peer, &mut msg),
            Err(Error::PubkeyPeerIdMismatch)
        ));
        let upper = PeerId::new(peer.as_str().to_uppercase());
        let (_, mut msg) = signed();
        msg.set_sender_id(upper.as_str().to_owned());
        assert!(matches!(
            verify_signed_sender(&upper, &mut msg),
            Err(Error::PubkeyPeerIdMismatch)
        ));
    }

    fn hybrid_signed() -> (PeerId, PushLogRequest, Keypair) {
        let seed = crate::identity::hybrid_seed(&crate::PeerSeeds::from_arrays([7; 32], [8; 32]));
        let key = Keypair::from_seed(IdentityAlg::Hybrid, seed.as_slice()).unwrap();
        let node = key.node_id();
        let peer = PeerId::new(pinc::node_to_string(&node));
        let mut pubkey = vec![0; IdentityAlg::Hybrid.public_key_len()];
        let len = key.public_key(&mut pubkey).unwrap();
        pubkey.truncate(len);
        let mut msg = PushLogRequest::new(
            "doc".into(),
            bytes::Bytes::from_static(&[1, 2, 3]),
            "collection".into(),
            "creator".into(),
            bytes::Bytes::from_static(b"block"),
        );
        msg.set_message_id("1".into());
        msg.set_version(p2p::MESSAGE_VERSION.to_string());
        msg.set_sender_id(peer.as_str().to_owned());
        msg.set_pubkey(pubkey);
        msg.set_signature(None);
        let bytes = defra_core::cbor::to_vec(&msg).unwrap();
        let mut signature = vec![0; IdentityAlg::Hybrid.signature_len()];
        let len = key.sign(&bytes, &mut signature).unwrap();
        signature.truncate(len);
        msg.set_signature(Some(signature));
        (peer, msg, key)
    }

    #[test]
    fn a_hybrid_message_verifies_when_both_halves_do() {
        let (peer, mut msg, _) = hybrid_signed();
        verify_signed_sender(&peer, &mut msg).unwrap();
    }

    #[test]
    fn a_hybrid_message_with_an_invalid_half_is_refused() {
        for half in [0, IdentityAlg::Hybrid.signature_len() - 1] {
            let (peer, mut msg, _) = hybrid_signed();
            msg.signature.as_mut().unwrap()[half] ^= 1;
            assert!(matches!(
                verify_signed_sender(&peer, &mut msg),
                Err(Error::InvalidSignature)
            ));
        }
    }

    #[test]
    fn a_hybrid_message_with_a_wrong_length_signature_is_refused_as_a_bad_signature() {
        let (peer, mut msg, _) = hybrid_signed();
        msg.signature.as_mut().unwrap().pop();
        assert!(matches!(
            verify_signed_sender(&peer, &mut msg),
            Err(Error::InvalidSignature)
        ));
    }
}

//! The streams this node opens: requests and their replies, and CAR fetches.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use bytes::Bytes;
use futures::FutureExt;
use pinc::{Connection, Hosted, RecvStream, SendStream};
use tracing::{debug, warn};

use p2p::error::{Error, Result};
use p2p::message::CarFetchRequest;
use p2p::transport::{FetchFailureCause, PeerId, TransportEvent};
use p2p::QueryId;

use super::addr::node_id;
use super::command::{Outbound, Reply};
use super::endpoint::Node;
use super::fetch_stats::{FetchOutcome, FetchTimer};
use super::services::{self, MAX_CAR_SIZE};
use super::wire::{self, pinc_error};

pub(super) const OPEN_STREAM_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a reply may take once the request is written. A CAR fetch waits
/// [`PincEndpointConfig::block_sync_timeout`](super::PincEndpointConfig) instead.
pub(super) const REQUEST_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// What a one-way message waits beyond the receiver's own deadlines for the
/// peer to end its side. The receiver may spend its idle deadline reading the
/// stream's tag and again its length, then its admit deadline waiting for
/// room, before it refuses busy; the wait outlasts all three, so a refusal
/// reaches the sender as a stream reset and not as a timeout.
const TELL_MARGIN: Duration = Duration::from_secs(5);

/// Each provider holds a share only while setting up its stream. The last
/// share hands the query ID back to the caller, including when a winner
/// cancels the remaining attempts. The caller's watchdog then covers every
/// outstanding CAR read and its landing grace.
pub(super) struct BlockHandoff {
    query_id: QueryId,
    reply: Cell<Option<Reply<QueryId>>>,
}

impl BlockHandoff {
    pub(super) fn new(query_id: QueryId, reply: Reply<QueryId>) -> Self {
        Self {
            query_id,
            reply: Cell::new(Some(reply)),
        }
    }

    pub(super) fn reject(&self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Err(Error::Transport(
                "no room for another pinc block sync".to_owned(),
            )));
        }
    }
}

impl Drop for BlockHandoff {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Ok(self.query_id));
        }
    }
}

/// How one provider's CAR fetch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CarOutcome {
    Success,
    SizeLimited,
    Busy,
    HeaderOnly,
    Empty,
    TimedOut,
    Failed,
}

impl CarOutcome {
    fn of(car: &[u8]) -> Self {
        if car.is_empty() {
            Self::Empty
        } else if p2p::sync::car::is_car_busy(car) {
            Self::Busy
        } else if p2p::sync::car::decode_car_oversized(car).is_ok_and(|notices| !notices.is_empty())
        {
            Self::SizeLimited
        } else if p2p::sync::car::car_has_any_block(car) {
            Self::Success
        } else {
            Self::HeaderOnly
        }
    }

    /// A shed serve answers busy; an older peer answers the same refusal empty.
    fn cause(self) -> FetchFailureCause {
        match self {
            Self::TimedOut => FetchFailureCause::TimedOut,
            Self::Empty | Self::Busy => FetchFailureCause::Refused,
            Self::HeaderOnly => FetchFailureCause::NoBlocks,
            Self::Success | Self::SizeLimited | Self::Failed => FetchFailureCause::Error,
        }
    }

    /// What the provider's fetch stats count this as.
    fn fetch_outcome(self) -> FetchOutcome {
        match self {
            Self::Success => FetchOutcome::Success,
            Self::SizeLimited => FetchOutcome::Partial,
            Self::TimedOut => FetchOutcome::TimedOut,
            Self::Busy => FetchOutcome::Busy,
            Self::Empty | Self::HeaderOnly | Self::Failed => FetchOutcome::Failed,
        }
    }
}

/// A request write the peer took none of within its deadline.
struct Stalled;

/// One step of a request's write, given `idle` to make progress.
async fn step<T>(
    idle: Duration,
    what: &'static str,
    step: impl std::future::Future<Output = std::result::Result<T, pinc::Error>>,
) -> std::result::Result<Result<T>, Stalled> {
    match p2p::rt::time::timeout(idle, step).await {
        Ok(done) => Ok(done.map_err(|e| pinc_error(what, e))),
        Err(_) => Err(Stalled),
    }
}

/// Writes all of `bytes`, one stream write at a time: each write has `idle`
/// to take some of them, so every byte the peer takes renews the deadline.
async fn write_taken<H>(
    send: &mut SendStream<H>,
    mut bytes: &[u8],
    idle: Duration,
    what: &'static str,
) -> std::result::Result<Result<()>, Stalled>
where
    H: Hosted,
{
    while !bytes.is_empty() {
        match step(idle, what, send.write(bytes)).await? {
            Ok(taken) => bytes = bytes.get(taken..).unwrap_or_default(),
            Err(error) => return Ok(Err(error)),
        }
    }
    Ok(Ok(()))
}

/// Writes `body`, framed, and ends the stream. Each stream write, and each
/// other step, has `idle` to make progress, so a peer that takes nothing for
/// that long stalls the write, and one that keeps taking bytes does not,
/// however long the whole body takes.
async fn write_request<H>(
    send: &mut SendStream<H>,
    urgency: u8,
    body: &[u8],
    idle: Duration,
) -> std::result::Result<Result<()>, Stalled>
where
    H: Hosted,
{
    if let Err(error) = step(idle, "stream urgency", send.set_urgency(urgency)).await? {
        return Ok(Err(error));
    }
    let length = match wire::length_prefix(body) {
        Ok(length) => length,
        Err(error) => return Ok(Err(error)),
    };
    if let Err(error) = write_taken(send, &length, idle, "write length").await? {
        return Ok(Err(error));
    }
    if let Err(error) = write_taken(send, body, idle, "write payload").await? {
        return Ok(Err(error));
    }
    step(idle, "finish request", send.finish()).await
}

/// The reply to an [`Outbound::AskAnswered`] request the peer took. When
/// the request's task ends before its reply came, as the endpoint's shutdown
/// ends it, the caller hears [`Error::NoReply`]: the request was sent.
struct WrittenAsk {
    peer_id: PeerId,
    reply: Option<Reply<Vec<u8>>>,
}

impl WrittenAsk {
    fn answer(mut self, answer: Result<Vec<u8>>) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(answer);
        }
    }
}

impl Drop for WrittenAsk {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Err(Error::NoReply {
                peer_id: self.peer_id.to_string(),
                reason: "the request's task ended before its reply came".to_owned(),
            }));
        }
    }
}

impl<H> Node<H>
where
    H: Hosted + 'static,
{
    /// Open a `tag` stream to `peer_id`, dialing it if no connection is held,
    /// write `body` and end the request. A peer that takes none of the
    /// request's bytes for
    /// [`PincEndpointConfig::request_write_timeout`](super::PincEndpointConfig)
    /// gets the stream reset, so every phase of a request ends on a
    /// deadline; a slow peer that keeps taking bytes renews it.
    async fn open_request(
        self: &Rc<Self>,
        peer_id: &PeerId,
        tag: &'static [u8],
        body: &[u8],
    ) -> Result<(Connection<H>, SendStream<H>, RecvStream<H>)> {
        let peer = node_id(peer_id)?;
        let connection = self.connection(&peer, Vec::new()).await?;
        self.open_request_on(connection, peer_id, tag, body).await
    }

    /// [`Self::open_request`] over `connection`, one the caller holds.
    async fn open_request_on(
        self: &Rc<Self>,
        connection: Connection<H>,
        peer_id: &PeerId,
        tag: &'static [u8],
        body: &[u8],
    ) -> Result<(Connection<H>, SendStream<H>, RecvStream<H>)> {
        let (mut send, recv) =
            p2p::rt::time::timeout(OPEN_STREAM_TIMEOUT, connection.open_bi_tagged(tag))
                .await
                .map_err(|_| Error::StreamOpen {
                    peer_id: peer_id.to_string(),
                    protocol: String::from_utf8_lossy(tag).into_owned(),
                    reason: "timed out opening a pinc stream".to_owned(),
                })?
                .map_err(|e| pinc_error("open stream", e))?;
        let written = write_request(
            &mut send,
            services::urgency_of(tag),
            body,
            self.request_write_timeout,
        )
        .await;
        let Ok(written) = written else {
            send.reset(super::serve::RESET_STALLED).await;
            return Err(Error::Transport(format!(
                "peer {peer_id} took no more of its {} request for {:?}",
                String::from_utf8_lossy(tag),
                self.request_write_timeout
            )));
        };
        written?;
        Ok((connection, send, recv))
    }

    /// Send a one-way message to `peer_id` over a session this node already
    /// holds: with none, nothing is dialed and the send fails. Answers once the
    /// peer ended its side, or as the stream ended without that (see
    /// [`Self::tell_outcome`]).
    pub(super) async fn tell_on_session(
        self: &Rc<Self>,
        peer_id: &PeerId,
        tag: &'static [u8],
        body: &[u8],
    ) -> Result<()> {
        let peer = node_id(peer_id)?;
        let Some(connection) = self.link(&peer) else {
            return Err(Error::Transport(format!(
                "no pinc session with peer {peer_id}"
            )));
        };
        let (_connection, _send, mut recv) =
            self.open_request_on(connection, peer_id, tag, body).await?;
        self.tell_outcome(&mut recv).await
    }

    /// How a one-way message ended, once its request is written: `Ok` when the
    /// peer ended its side; the peer's reset or stop code as
    /// `Error::StreamReset`, so a refusal can be retried; the connection's loss
    /// as a transport error; and a peer that never ended its side as
    /// `Error::ResponseTimeout`.
    async fn tell_outcome(&self, recv: &mut RecvStream<H>) -> Result<()> {
        let deadlines = self.budget.deadlines();
        let wait = deadlines.idle * 2 + deadlines.admit + TELL_MARGIN;
        match p2p::rt::time::timeout(wait, recv.read_to_end(16)).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(pinc_error("tell", error)),
            Err(_) => Err(Error::ResponseTimeout),
        }
    }

    /// Run one outbound request and answer `reply` as `outbound` says.
    pub(super) async fn request(
        self: Rc<Self>,
        peer_id: PeerId,
        tag: &'static [u8],
        body: Bytes,
        outbound: Outbound,
        reply: Reply<Vec<u8>>,
    ) {
        let max_reply = services::lookup(tag).map_or(services::MAX_MESSAGE_SIZE, |s| s.max_message);
        let opened = self.open_request(&peer_id, tag, body.as_ref()).await;
        drop(body);
        let (connection, _send, mut recv) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        match outbound {
            Outbound::Tell => {
                let outcome = self.tell_outcome(&mut recv).await.map(|()| Vec::new());
                let _ = reply.send(outcome);
            }
            Outbound::Ask => {
                let _ = reply.send(read_reply_bytes(&connection, &mut recv, max_reply).await);
            }
            Outbound::AskAnswered => {
                let asked = WrittenAsk {
                    peer_id: peer_id.clone(),
                    reply: Some(reply),
                };
                let answer = read_reply_bytes(&connection, &mut recv, max_reply)
                    .await
                    .map_err(|error| Error::NoReply {
                        peer_id: peer_id.to_string(),
                        reason: error.to_string(),
                    });
                asked.answer(answer);
            }
            Outbound::Event {
                to_event,
                answer_when_sent,
            } => {
                let mut reply = Some(reply);
                if answer_when_sent {
                    if let Some(reply) = reply.take() {
                        let _ = reply.send(Ok(Vec::new()));
                    }
                }
                let event = read_reply_bytes(&connection, &mut recv, max_reply)
                    .await
                    .and_then(|bytes| to_event(peer_id.clone(), bytes));
                match event {
                    Ok(event) => {
                        if self.events.send(event).await.is_err() {
                            debug!("Event channel closed, cannot emit a pinc reply");
                        }
                        if let Some(reply) = reply.take() {
                            let _ = reply.send(Ok(Vec::new()));
                        }
                    }
                    Err(error) => {
                        debug!(%peer_id, tag = %String::from_utf8_lossy(tag), %error, "no pinc reply on the request stream");
                        if let Some(reply) = reply.take() {
                            let _ = reply.send(Err(error));
                        }
                    }
                }
            }
        }
    }

    /// Fetch `request` from `peer_id`, measured in its fetch stats. A fetch
    /// dropped before it ends, as the losers of a block sync are, only
    /// leaves flight.
    async fn fetch_car(
        self: &Rc<Self>,
        peer_id: &PeerId,
        request: &CarFetchRequest,
        handoff: Rc<BlockHandoff>,
    ) -> Result<Vec<u8>> {
        let mut timer = self.fetch_stats.start(peer_id);
        let fetched = self
            .fetch_car_timed(peer_id, request, &mut timer, handoff)
            .await;
        let outcome = match &fetched {
            Ok(car) => {
                let outcome = CarOutcome::of(car);
                if matches!(outcome, CarOutcome::Success | CarOutcome::SizeLimited)
                    && p2p::sync::car::car_has_any_block(car)
                {
                    timer.carried_blocks();
                }
                outcome
            }
            Err(Error::ResponseTimeout) => CarOutcome::TimedOut,
            Err(_) => CarOutcome::Failed,
        };
        timer.finish(outcome.fetch_outcome());
        fetched
    }

    async fn fetch_car_timed(
        self: &Rc<Self>,
        peer_id: &PeerId,
        request: &CarFetchRequest,
        timer: &mut FetchTimer,
        handoff: Rc<BlockHandoff>,
    ) -> Result<Vec<u8>> {
        // Progress renews the write idle timer. Bound setup as a whole while
        // the caller still has no query ID with which to cancel the request.
        let setup_budget = OPEN_STREAM_TIMEOUT.saturating_add(self.request_write_timeout);
        let (connection, _send, mut recv) = p2p::rt::time::timeout(
            setup_budget,
            self.open_request(peer_id, services::STREAM_CAR, &wire::encode(request)?),
        )
        .await
        .map_err(|_| Error::ResponseTimeout)??;
        drop(handoff);
        let read = wire::read_to_end_observed(&mut recv, MAX_CAR_SIZE, |len| timer.received(len));
        let car = futures::select_biased! {
            car = p2p::rt::time::timeout(self.block_sync_timeout, read).fuse() => {
                car.map_err(|_| Error::ResponseTimeout)?
            }
            reason = connection.closed().fuse() => Err(pinc_error("CAR fetch", reason)),
        };
        let rtt = connection.stats().await.ok().map(|stats| stats.rtt);
        timer.saw_rtt(rtt.filter(|rtt| !rtt.is_zero()));
        car
    }

    /// Fetch `request` from every provider at once. The first reply that
    /// carries blocks ends the others; its completion comes from the engine
    /// once the blocks are stored. With none, a failure completes the query.
    pub(super) async fn block_sync(
        self: Rc<Self>,
        query_id: QueryId,
        request: CarFetchRequest,
        providers: Vec<PeerId>,
        handoff: Rc<BlockHandoff>,
    ) {
        let mut attempts = futures::stream::FuturesUnordered::new();
        for provider in &providers {
            let node = Rc::clone(&self);
            let request = request.clone();
            let provider = provider.clone();
            let handoff = Rc::clone(&handoff);
            attempts.push(async move {
                let outcome = match node.fetch_car(&provider, &request, handoff).await {
                    Ok(car) => {
                        let outcome = CarOutcome::of(&car);
                        if node
                            .events
                            .send(TransportEvent::CarFetchResponse {
                                query_id: Some(query_id),
                                peer_id: provider.clone(),
                                root_cid: request.root_cid,
                                car_data: car,
                            })
                            .await
                            .is_err()
                        {
                            warn!("Event channel closed, cannot emit CarFetchResponse");
                        }
                        outcome
                    }
                    Err(Error::ResponseTimeout) => CarOutcome::TimedOut,
                    Err(error) => {
                        debug!(%provider, %error, "pinc CAR fetch failed");
                        CarOutcome::Failed
                    }
                };
                (provider, outcome)
            });
        }
        drop(handoff);
        let mut failures = Vec::new();
        let mut any_success = false;
        let mut size_limited = false;
        while let Some((provider, outcome)) = futures::StreamExt::next(&mut attempts).await {
            match outcome {
                CarOutcome::Success => {
                    any_success = true;
                    break;
                }
                CarOutcome::SizeLimited => {
                    size_limited = true;
                    failures.push((provider, outcome));
                }
                _ => failures.push((provider, outcome)),
            }
        }
        drop(attempts);
        if any_success || size_limited {
            return;
        }
        let cause = failures
            .iter()
            .map(|(_, outcome)| outcome.cause())
            .max()
            .unwrap_or(FetchFailureCause::Error);
        let busy = !failures.is_empty() && failures.iter().all(|(_, o)| *o == CarOutcome::Busy);
        let error = format!(
            "CAR fetch failed: {} provider(s) tried, none returned usable blocks (root={}); outcomes=[{}]",
            providers.len(),
            request.root_cid,
            failures
                .iter()
                .map(|(provider, outcome)| format!("{provider}:{outcome:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if self
            .events
            .send(TransportEvent::BlockSyncComplete {
                query_id,
                success: false,
                cause: Some(cause),
                error: Some(error),
                provider_busy: busy,
            })
            .await
            .is_err()
        {
            warn!("Event channel closed, cannot emit BlockSyncComplete");
        }
    }
}

/// The reply's bytes, read within the deadline and before the connection
/// ends.
pub(super) async fn read_reply_bytes<H>(
    connection: &Connection<H>,
    recv: &mut RecvStream<H>,
    max_reply: usize,
) -> Result<Vec<u8>>
where
    H: Hosted,
{
    let read = async {
        let len = wire::read_length(recv).await?;
        if len > max_reply {
            recv.stop(super::serve::RESET_MESSAGE_TOO_LARGE).await;
            return Err(Error::Codec(format!(
                "reply too large: {len} bytes exceeds limit of {max_reply} bytes"
            )));
        }
        let mut body = vec![0u8; len];
        recv.read_exact(&mut body)
            .await
            .map_err(|e| pinc_error("read reply", e))?;
        Ok(body)
    };
    futures::select_biased! {
        bytes = p2p::rt::time::timeout(REQUEST_RESPONSE_TIMEOUT, read).fuse() => {
            bytes.map_err(|_| Error::ResponseTimeout)?
        }
        reason = connection.closed().fuse() => Err(pinc_error("reply", reason)),
    }
}

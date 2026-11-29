//! Request-response and fire-and-forget RPC helpers for the iroh endpoint.

use rapidhash::fast::RandomState;
use std::sync::Arc;

use crate::rt::oneshot;
use futures::FutureExt;
use iroh::{Endpoint, EndpointAddr};
use kovan_map::HopscotchMap;
use tracing::{debug, warn};

use crate::message::{CarFetchRequest, PushLogReply};
use crate::sync::DispatchSender;
use crate::transport::{FetchFailureCause, PeerId, TransportEvent};
use crate::QueryId;

use super::endpoint_config::PeerAdmission;
use super::endpoint_streams::{adopt_new_connection, ConnectionDirection, ConnectionLifecycle};
use super::fetch_stats::{selected_path_rtt, FetchOutcome, FetchStats, FetchTimer};
use super::gossip::GossipHandle;
use super::peer_map::{parse_endpoint_id, SharedPeerMap};
use super::protocol_stream::{ProtocolRecvStream, ProtocolSendStream};
use super::protocols;
use super::services;
use super::stream_protocols::StreamProtocol;

/// Shared authenticated paths per peer. Modern RPC prefers the current mux;
/// a separate legacy slot preserves 0.1 reuse without racing that selection.
pub(super) struct ConnectionCacheState {
    connections: HopscotchMap<iroh::EndpointId, iroh::endpoint::Connection, RandomState>,
    legacy_connections: HopscotchMap<iroh::EndpointId, iroh::endpoint::Connection, RandomState>,
    dial_guards: HopscotchMap<iroh::EndpointId, Arc<regolith::sync::Mutex<()>>, RandomState>,
    /// Every connection we dial carries gossip too, so gossip hears of it.
    pub(super) gossip: GossipHandle,
    /// Set once by the endpoint's event loop, so a connection this cache dials
    /// is adopted and serves the peer's streams. Test fixtures leave it unset.
    pub(super) lifecycle: regolith::sync::OnceCell<ConnectionLifecycle>,
}

pub(super) type ConnectionCache = Arc<ConnectionCacheState>;

#[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
pub(super) fn new_connection_cache(gossip: GossipHandle) -> ConnectionCache {
    Arc::new(ConnectionCacheState {
        connections: HopscotchMap::with_hasher(RandomState::default()),
        legacy_connections: HopscotchMap::with_hasher(RandomState::default()),
        dial_guards: HopscotchMap::with_hasher(RandomState::default()),
        gossip,
        lifecycle: regolith::sync::OnceCell::new(),
    })
}

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const OPEN_STREAM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Timeout for request-response round trips.
///
/// Covers the time from sending the request to receiving the full response.
/// Longer than the fire-and-forget timeout (5 s) because the remote peer
/// needs time to process the request before replying.
pub(super) const REQUEST_RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Debug, Clone)]
struct CarFetchAttempt {
    provider: PeerId,
    outcome: CarFetchOutcome,
}

#[derive(Debug, Clone)]
enum CarFetchOutcome {
    Success,
    SizeLimited,
    InvalidPeerId(String),
    ConnectFailed(String),
    OpenBiFailed(String),
    WriteFailed(String),
    ReadFailed(String),
    ResponseTimedOut,
    EmptyResponse,
    HeaderOnlyCar,
    Busy,
    EventChannelClosed,
}

impl CarFetchOutcome {
    fn is_success(&self) -> bool {
        matches!(self, Self::Success)
    }

    fn fetch_outcome(&self) -> FetchOutcome {
        match self {
            Self::Success => FetchOutcome::Success,
            Self::SizeLimited => FetchOutcome::Partial,
            Self::ResponseTimedOut => FetchOutcome::TimedOut,
            Self::Busy => FetchOutcome::Busy,
            _ => FetchOutcome::Failed,
        }
    }

    /// A shed serve answers busy; an older peer answers the same refusal empty.
    fn failure_cause(&self) -> FetchFailureCause {
        match self {
            Self::ResponseTimedOut => FetchFailureCause::TimedOut,
            Self::EmptyResponse | Self::Busy => FetchFailureCause::Refused,
            Self::HeaderOnlyCar => FetchFailureCause::NoBlocks,
            Self::Success
            | Self::SizeLimited
            | Self::InvalidPeerId(_)
            | Self::ConnectFailed(_)
            | Self::OpenBiFailed(_)
            | Self::WriteFailed(_)
            | Self::ReadFailed(_)
            | Self::EventChannelClosed => FetchFailureCause::Error,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::SizeLimited => "size_limited",
            Self::InvalidPeerId(_) => "invalid_peer_id",
            Self::ConnectFailed(_) => "connect_failed",
            Self::OpenBiFailed(_) => "open_bi_failed",
            Self::WriteFailed(_) => "write_failed",
            Self::ReadFailed(_) => "read_failed",
            Self::ResponseTimedOut => "response_timed_out",
            Self::EmptyResponse => "empty_response",
            Self::HeaderOnlyCar => "header_only_car",
            Self::Busy => "busy",
            Self::EventChannelClosed => "event_channel_closed",
        }
    }

    fn detail(&self) -> Option<&str> {
        match self {
            Self::InvalidPeerId(detail)
            | Self::ConnectFailed(detail)
            | Self::OpenBiFailed(detail)
            | Self::WriteFailed(detail)
            | Self::ReadFailed(detail) => Some(detail),
            Self::Success
            | Self::SizeLimited
            | Self::ResponseTimedOut
            | Self::EmptyResponse
            | Self::HeaderOnlyCar
            | Self::Busy
            | Self::EventChannelClosed => None,
        }
    }
}

fn aggregate_failure_cause(attempts: &[CarFetchAttempt]) -> FetchFailureCause {
    attempts
        .iter()
        .map(|attempt| attempt.outcome.failure_cause())
        .max()
        .unwrap_or(FetchFailureCause::Error)
}

fn summarize_car_fetch_attempts(attempts: &[CarFetchAttempt]) -> String {
    const MAX_ATTEMPTS: usize = 4;

    let mut parts = Vec::new();
    for attempt in attempts.iter().take(MAX_ATTEMPTS) {
        let mut summary = format!("{}:{}", attempt.provider, attempt.outcome.label());
        if let Some(detail) = attempt.outcome.detail() {
            summary.push('(');
            summary.push_str(detail);
            summary.push(')');
        }
        parts.push(summary);
    }

    if attempts.len() > MAX_ATTEMPTS {
        parts.push(format!("+{} more", attempts.len() - MAX_ATTEMPTS));
    }

    parts.join(", ")
}

fn summarize_cid_sample(cids: &[cid::Cid]) -> String {
    const MAX_CIDS: usize = 4;

    let mut parts: Vec<String> = cids
        .iter()
        .take(MAX_CIDS)
        .map(ToString::to_string)
        .collect();

    if cids.len() > MAX_CIDS {
        parts.push(format!("+{} more", cids.len() - MAX_CIDS));
    }

    parts.join(", ")
}

fn endpoint_addr(
    endpoint_id: iroh::EndpointId,
    direct_addr: Option<std::net::SocketAddr>,
) -> EndpointAddr {
    let mut addr = EndpointAddr::from(endpoint_id);
    if let Some(sa) = direct_addr {
        addr = addr.with_ip_addr(sa);
    }
    addr
}

async fn connect_once(
    endpoint: &Endpoint,
    endpoint_id: iroh::EndpointId,
    direct_addr: Option<std::net::SocketAddr>,
) -> crate::error::Result<iroh::endpoint::Connection> {
    crate::rt::time::timeout(
        CONNECT_TIMEOUT,
        connect_mux(endpoint, endpoint_addr(endpoint_id, direct_addr)),
    )
    .await
    .map_err(|_| {
        crate::error::Error::Dial(format!("timed out after {}s", CONNECT_TIMEOUT.as_secs()))
    })?
}

/// Dials the mux, offering the version before gossip moved onto it so older
/// peers still connect.
pub(super) async fn connect_mux(
    endpoint: &Endpoint,
    addr: iroh::EndpointAddr,
) -> crate::error::Result<iroh::endpoint::Connection> {
    let options = iroh::endpoint::ConnectOptions::new()
        .with_additional_alpns(vec![protocols::ALPN_MUX_V1.to_vec()]);
    let connecting = endpoint
        .connect_with_opts(addr, protocols::ALPN_MUX, options)
        .await
        .map_err(|e| crate::error::Error::Dial(e.to_string()))?;
    connecting
        .await
        .map_err(|e| crate::error::Error::Dial(e.to_string()))
}

/// Open a stream for `tag` on the peer's shared connection and announce which
/// protocol it carries.
async fn open_tagged_stream(
    connection: &iroh::endpoint::Connection,
    peer_id: &PeerId,
    tag: &[u8],
) -> crate::error::Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
    let (mut send, recv) = crate::rt::time::timeout(OPEN_STREAM_TIMEOUT, connection.open_bi())
        .await
        .map_err(|_| {
            crate::error::Error::Transport(format!(
                "timed out opening {} stream to {} after {}s",
                String::from_utf8_lossy(tag),
                peer_id,
                OPEN_STREAM_TIMEOUT.as_secs()
            ))
        })?
        .map_err(|e| crate::error::Error::Transport(e.to_string()))?;

    protocols::write_stream_tag(&mut send, tag).await?;
    Ok((send, recv))
}

/// The peer's shared connection, if one is cached and still open. A closed
/// entry is dropped rather than handed out, so the caller redials.
pub(super) fn cached_connection(
    cache: &ConnectionCache,
    peer_id: &PeerId,
) -> crate::error::Result<Option<iroh::endpoint::Connection>> {
    let endpoint_id = parse_endpoint_id(peer_id)?;
    for connections in [&cache.connections, &cache.legacy_connections] {
        match connections.get(&endpoint_id) {
            Some(connection) if connection.close_reason().is_none() => return Ok(Some(connection)),
            Some(closed) => evict_connection(cache, endpoint_id, &closed),
            None => {}
        }
    }
    Ok(None)
}

/// Keep protocol-specific paths separate so a concurrent legacy publication
/// cannot overwrite a modern handle. The key comes from QUIC, not the caller.
/// Returns the entry this insert replaced.
pub(super) fn remember_connection(
    cache: &ConnectionCache,
    connection: &iroh::endpoint::Connection,
) -> Option<iroh::endpoint::Connection> {
    let connections = match connection.alpn() {
        protocols::ALPN_MUX => &cache.connections,
        protocols::ALPN_MUX_V1 => &cache.legacy_connections,
        _ => return None,
    };
    connections.insert(connection.remote_id(), connection.clone())
}

/// Put back the entry a refused publish displaced, unless another publish has
/// replaced the refused one since.
pub(super) fn restore_displaced_connection(
    cache: &ConnectionCache,
    refused: &iroh::endpoint::Connection,
    displaced: Option<iroh::endpoint::Connection>,
) {
    evict_connection(cache, refused.remote_id(), refused);
    let Some(displaced) = displaced.filter(|displaced| displaced.close_reason().is_none()) else {
        return;
    };
    let connections = match displaced.alpn() {
        protocols::ALPN_MUX => &cache.connections,
        protocols::ALPN_MUX_V1 => &cache.legacy_connections,
        _ => return,
    };
    let _ = connections.insert_if_absent(displaced.remote_id(), displaced);
}

/// Remove only this handle, leaving replacements visible to concurrent disconnects.
pub(super) fn evict_connection(
    cache: &ConnectionCache,
    endpoint_id: iroh::EndpointId,
    connection: &iroh::endpoint::Connection,
) {
    let connections = if connection.alpn() == protocols::ALPN_MUX_V1 {
        &cache.legacy_connections
    } else {
        &cache.connections
    };
    connections.remove_if(&endpoint_id, |cached| {
        cached.stable_id() == connection.stable_id()
    });
}

/// Drop a peer's shared connection, but only once QUIC has actually closed it:
/// a stream-level failure must not evict the transport every other protocol is
/// still using. The `stable_id` check avoids racing a concurrent dial.
pub(super) fn evict_if_closed(
    cache: &ConnectionCache,
    peer_id: &PeerId,
    connection: &iroh::endpoint::Connection,
) {
    if connection.close_reason().is_none() {
        return;
    }
    let Ok(endpoint_id) = parse_endpoint_id(peer_id) else {
        return;
    };
    evict_connection(cache, endpoint_id, connection);
}

/// Retire a shared connection that stayed transport-open but failed to answer
/// an application request before its deadline.
///
/// QUIC can keep reporting a path as open after a mobile network transition
/// even though no request on that path can make progress. Reusing that cached
/// handle makes every durable retry wait on the same poisoned connection. The
/// stable-id check preserves a newer connection installed by a concurrent
/// dial, while closing this handle also tears down any clones retained by the
/// peer map.
fn retire_timed_out_connection(
    cache: &ConnectionCache,
    peer_id: &PeerId,
    connection: &iroh::endpoint::Connection,
) {
    let Ok(endpoint_id) = parse_endpoint_id(peer_id) else {
        connection.close(DISCONNECT_ERROR_CODE.into(), b"response timeout");
        return;
    };
    evict_connection(cache, endpoint_id, connection);
    connection.close(DISCONNECT_ERROR_CODE.into(), b"response timeout");
}

/// The per-peer dial guard. A guard is dropped from the table when its dial
/// fails or the peer's cached connection is closed, so the table holds one
/// entry per peer that is cached or being dialled.
fn dial_guard(
    cache: &ConnectionCache,
    endpoint_id: iroh::EndpointId,
) -> Arc<regolith::sync::Mutex<()>> {
    cache
        .dial_guards
        .get_or_insert(endpoint_id, Arc::new(regolith::sync::Mutex::new(())))
}

/// QUIC application error code used when locally closing a connection in
/// response to a `disconnect` request.
pub(super) const DISCONNECT_ERROR_CODE: u32 = 0;

/// Close and remove the cached connection to `endpoint_id`.
///
/// Used by `disconnect` to tear down the outbound-send connection cache for a
/// peer. Closing is idempotent — a peer with no cached connection is a no-op.
pub(super) fn close_cached_connections(cache: &ConnectionCache, endpoint_id: &iroh::EndpointId) {
    for connections in [&cache.connections, &cache.legacy_connections] {
        while let Some(connection) = connections.remove(endpoint_id) {
            connection.close(DISCONNECT_ERROR_CODE.into(), b"disconnect");
        }
    }
    cache.dial_guards.remove(endpoint_id);
}

/// Hang up every connection we hold to a peer: all handles retained in
/// `peer_map` (the inbound connection the peer dialled, plus our own outbound
/// one) and the cached outbound-send connection. Each stream task then observes
/// the `accept_bi` error and decrements the count until it reaches zero and
/// `PeerDisconnected` is emitted. Idempotent.
pub(super) fn close_peer_connections(
    peer_map: &SharedPeerMap,
    cache: &ConnectionCache,
    endpoint_id: &iroh::EndpointId,
) {
    for connection in peer_map.take_connections(endpoint_id) {
        connection.close(DISCONNECT_ERROR_CODE.into(), b"disconnect");
    }
    close_cached_connections(cache, endpoint_id);
}

/// The peer's shared connection, dialling it if this is the first protocol to
/// need it.
///
/// This is the one gate covering every RPC outbound dial: every helper in
/// this file reaches the network through here, so a revoked peer is refused
/// once, for all of them. `handle_dial` gates the explicit-dial path
/// separately.
async fn connect_with_cache(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    admission: &PeerAdmission,
) -> crate::error::Result<iroh::endpoint::Connection> {
    let endpoint_id = parse_endpoint_id(peer_id)?;
    if !admission.admits_outbound(&endpoint_id) {
        return Err(crate::error::Error::Dial(format!(
            "refusing to dial {peer_id}: peer is revoked"
        )));
    }

    if let Some(connection) = cached_connection(cache, peer_id)? {
        return Ok(connection);
    }

    let guard = dial_guard(cache, endpoint_id);
    let _dial_guard = guard.lock().await;

    // Another protocol may have established the shared connection while this
    // request waited on the dial guard.
    if let Some(connection) = cached_connection(cache, peer_id)? {
        return Ok(connection);
    }

    let connection = match connect_with_direct_addr_fallback(endpoint, peer_id, direct_addr).await {
        Ok(connection) => connection,
        Err(error) => {
            cache.dial_guards.remove(&endpoint_id);
            return Err(error);
        }
    };
    let Some(lifecycle) = cache.lifecycle.get() else {
        // A cache with no lifecycle (a fixture's) still makes the dial-vs-revoke
        // check adoption makes: cache first, recheck second, so a revoke that
        // ran during the dial either finds this connection or is found here.
        remember_connection(cache, &connection);
        if !admission.admits_outbound(&endpoint_id) {
            close_cached_connections(cache, &endpoint_id);
            connection.close(DISCONNECT_ERROR_CODE.into(), b"peer revoked");
            return Err(crate::error::Error::Dial(format!(
                "dial to {peer_id} raced a revoke: connection closed"
            )));
        }
        cache.gossip.connected(endpoint_id, &connection);
        return Ok(connection);
    };
    adopt_new_connection(
        lifecycle,
        cache,
        connection.clone(),
        direct_addr,
        ConnectionDirection::Outbound,
    )
    .await?;
    crate::model_trace!(Reconnect {
        peer: peer_id.to_string(),
        mode: crate::model_trace::ConnMode::Dialer,
    });
    Ok(connection)
}

/// Dial the mux, preferring a known direct address before falling back to
/// discovery.
async fn connect_with_direct_addr_fallback(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    direct_addr: Option<std::net::SocketAddr>,
) -> crate::error::Result<iroh::endpoint::Connection> {
    let endpoint_id = parse_endpoint_id(peer_id)?;

    if let Some(sa) = direct_addr {
        match connect_once(endpoint, endpoint_id, Some(sa)).await {
            Ok(connection) => return Ok(connection),
            Err(error) => {
                debug!(
                    peer_id = %peer_id,
                    direct_addr = %sa,
                    error = %error,
                    "Direct iroh dial failed, retrying without cached direct address"
                );
            }
        }
    }

    connect_once(endpoint, endpoint_id, None).await
}

/// Send a request and wait for a response (bidirectional stream).
///
/// `direct_addr` is an optional cached socket address for the peer; when provided it is
/// added to the `EndpointAddr` so iroh can connect directly without relay discovery.
pub(super) async fn handle_request_response<Req, Resp>(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    tag: &[u8],
    request: &Req,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    admission: &PeerAdmission,
) -> crate::error::Result<Resp>
where
    Req: serde::Serialize,
    Resp: serde::de::DeserializeOwned,
{
    let connection = connect_with_cache(endpoint, peer_id, direct_addr, cache, admission).await?;

    let (mut send, mut recv) = match open_tagged_stream(&connection, peer_id, tag).await {
        Ok(streams) => streams,
        Err(error) => {
            evict_if_closed(cache, peer_id, &connection);
            return Err(error);
        }
    };

    if let Err(error) = protocols::write_message(&mut send, request).await {
        evict_if_closed(cache, peer_id, &connection);
        return Err(error);
    }
    if let Err(error) = send
        .finish()
        .map_err(|e| crate::error::Error::Transport(e.to_string()))
    {
        evict_if_closed(cache, peer_id, &connection);
        return Err(error);
    }

    let response: Resp = crate::rt::time::timeout(
        REQUEST_RESPONSE_TIMEOUT,
        protocols::read_message(&mut recv, protocols::MAX_MESSAGE_SIZE),
    )
    .await
    .map_err(|_| {
        warn!(
            peer_id = %peer_id,
            stream_tag = %String::from_utf8_lossy(tag),
            timeout_secs = REQUEST_RESPONSE_TIMEOUT.as_secs(),
            "request-response timed out waiting for peer"
        );
        retire_timed_out_connection(cache, peer_id, &connection);
        crate::error::Error::ResponseTimeout
    })?
    .inspect_err(|_| {
        evict_if_closed(cache, peer_id, &connection);
    })?;
    Ok(response)
}

/// Send a two-stream PushLog request and read its reply from the same stream.
pub(super) async fn handle_two_stream_request(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    request: &crate::message::PushLogRequest,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    admission: &PeerAdmission,
) -> crate::error::Result<PushLogReply> {
    let connection = connect_with_cache(endpoint, peer_id, direct_addr, cache, admission).await?;

    let (mut send, mut recv) =
        match open_tagged_stream(&connection, peer_id, protocols::STREAM_TWOSTREAM).await {
            Ok(streams) => streams,
            Err(error) => {
                evict_if_closed(cache, peer_id, &connection);
                return Err(error);
            }
        };

    if let Err(error) = protocols::write_message(&mut send, request).await {
        evict_if_closed(cache, peer_id, &connection);
        return Err(error);
    }
    if let Err(error) = send
        .finish()
        .map_err(|e| crate::error::Error::Transport(e.to_string()))
    {
        evict_if_closed(cache, peer_id, &connection);
        return Err(error);
    }

    let wait_for_reply = protocols::read_message(&mut recv, protocols::MAX_MESSAGE_SIZE);

    // A closed connection must release this attempt so durable retry and newer
    // heads do not wait behind dead requests occupying every per-peer sender
    // slot.
    let wait_for_reply_or_disconnect = async {
        futures::select_biased! {
            reply = wait_for_reply.fuse() => reply,
            reason = connection.closed().fuse() => Err(crate::error::Error::Transport(
                format!("PushLog connection closed before acknowledgement: {reason}")
            )),
        }
    };
    crate::rt::time::timeout(REQUEST_RESPONSE_TIMEOUT, wait_for_reply_or_disconnect)
        .await
        .map_err(|_| {
            warn!(
                peer_id = %peer_id,
                timeout_secs = REQUEST_RESPONSE_TIMEOUT.as_secs(),
                "two-stream request timed out waiting for its reply"
            );
            retire_timed_out_connection(cache, peer_id, &connection);
            crate::error::Error::ResponseTimeout
        })?
        .inspect_err(|_| {
            evict_if_closed(cache, peer_id, &connection);
        })
}

/// Open a stream for `tag`, write `msg` and finish our side. Returns the
/// connection and the stream's receive side.
async fn send_on_new_stream<T>(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    tag: &[u8],
    msg: &T,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    admission: &PeerAdmission,
) -> crate::error::Result<(iroh::endpoint::Connection, iroh::endpoint::RecvStream)>
where
    T: serde::Serialize,
{
    let connection = connect_with_cache(endpoint, peer_id, direct_addr, cache, admission).await?;

    let (mut send, recv) = match open_tagged_stream(&connection, peer_id, tag).await {
        Ok(streams) => streams,
        Err(error) => {
            evict_if_closed(cache, peer_id, &connection);
            return Err(error);
        }
    };

    if let Err(error) = protocols::write_message(&mut send, msg).await {
        evict_if_closed(cache, peer_id, &connection);
        return Err(error);
    }
    if let Err(error) = send
        .finish()
        .map_err(|e| crate::error::Error::Transport(e.to_string()))
    {
        evict_if_closed(cache, peer_id, &connection);
        return Err(error);
    }
    Ok((connection, recv))
}

/// Open a stream for `protocol` on the peer's shared connection and write
/// `request` as its first message, leaving the send half open.
///
/// The halves are wrapped as soon as the stream opens, so a send half dropped
/// from here on (a failed write, or an opener that stopped waiting for the
/// reply) resets the stream rather than finishing it, and the peer never reads
/// a whole request followed by a clean end.
pub(super) async fn open_protocol_stream(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    protocol: &StreamProtocol,
    request: &[u8],
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    admission: &PeerAdmission,
) -> crate::error::Result<(ProtocolSendStream, ProtocolRecvStream)> {
    let connection = connect_with_cache(endpoint, peer_id, direct_addr, cache, admission).await?;
    let (send, recv) = match open_tagged_stream(&connection, peer_id, protocol.tag).await {
        Ok(streams) => streams,
        Err(error) => {
            evict_if_closed(cache, peer_id, &connection);
            return Err(error);
        }
    };
    // Only fails on a stream that is already closed, which the write below reports.
    let _ = send.set_priority(protocol.priority.send_priority());
    let (mut send, recv) = (ProtocolSendStream::new(send), ProtocolRecvStream::new(recv));
    // Written here rather than with `write_payload`, so a peer that refuses the
    // request (busy, too large) surfaces as `StreamReset` with its code.
    let len = (request.len() as u32).to_be_bytes();
    for part in [&len[..], request] {
        if let Err(error) = send.write_all(part).await {
            evict_if_closed(cache, peer_id, &connection);
            return Err(error);
        }
    }
    Ok((send, recv))
}

async fn send_one_way_message<T: serde::Serialize>(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    tag: &[u8],
    msg: &T,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    admission: &PeerAdmission,
) -> crate::error::Result<()> {
    let (_, mut recv) =
        send_on_new_stream(endpoint, peer_id, tag, msg, direct_addr, cache, admission).await?;

    // Wait for peer to close their side of the stream (via RESET_STREAM or FIN).
    // This ensures the connection stays open long enough for the peer's accept_bi()
    // to run and read the message before CONNECTION_CLOSE is sent.
    let _ = crate::rt::time::timeout(std::time::Duration::from_secs(5), recv.read_to_end(16)).await;

    Ok(())
}

/// Send a request whose reply is emitted as a transport event, and report on
/// `sent` once the request is written. On mux 0.2 the reply comes back on the
/// request's stream and is read here, within `reply_tag`'s size limit; an
/// older peer opens a `reply_tag` stream of its own, which admission checks
/// against the expected replies.
#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_reply_on_stream<Req, Reply, ToEvent>(
    endpoint: &Endpoint,
    peer_id: PeerId,
    tag: &[u8],
    reply_tag: &[u8],
    request: &Req,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    admission: &PeerAdmission,
    event_tx: &DispatchSender<TransportEvent<iroh::endpoint::SendStream>>,
    sent: oneshot::Sender<crate::error::Result<()>>,
    to_event: ToEvent,
) where
    Req: serde::Serialize,
    Reply: crate::message::Message + serde::Serialize + serde::de::DeserializeOwned + Clone,
    ToEvent: FnOnce(PeerId, Reply) -> TransportEvent<iroh::endpoint::SendStream>,
{
    let (connection, mut recv) = match send_on_new_stream(
        endpoint,
        &peer_id,
        tag,
        request,
        direct_addr,
        cache,
        admission,
    )
    .await
    {
        Ok(sent_on) => {
            let _ = sent.send(Ok(()));
            sent_on
        }
        Err(error) => {
            let _ = sent.send(Err(error));
            return;
        }
    };
    if connection.alpn() != protocols::ALPN_MUX {
        let _ =
            crate::rt::time::timeout(std::time::Duration::from_secs(5), recv.read_to_end(16)).await;
        return;
    }

    let max_message = services::lookup(reply_tag)
        .expect("every reply tag is a service")
        .max_message;
    let reply = crate::rt::time::timeout(
        REQUEST_RESPONSE_TIMEOUT,
        read_reply::<Reply>(&mut recv, max_message),
    )
    .await
    .map_err(|_| crate::error::Error::ResponseTimeout)
    .and_then(|read| read)
    .and_then(|reply| {
        super::endpoint_streams::verify_iroh_message(&reply)?;
        super::endpoint_streams::ensure_iroh_signed_sender(&peer_id, reply.sender_id())?;
        Ok(reply)
    });
    match reply {
        Ok(reply) => {
            if event_tx.send(to_event(peer_id, reply)).await.is_err() {
                debug!("Event channel closed, cannot emit a reply");
            }
        }
        Err(error) => {
            debug!(peer_id = %peer_id, stream_tag = %String::from_utf8_lossy(tag), error = %error, "No reply on the request stream");
        }
    }
}

/// Write an encoded reply on its request's stream and finish it. A requester
/// that stops reading gets the stream reset once `deadline` passes, so the
/// serving task does not wait on it for the connection's life.
pub(super) async fn reply_on_stream(
    mut send_stream: iroh::endpoint::SendStream,
    payload: &[u8],
    deadline: std::time::Duration,
) -> crate::error::Result<()> {
    let written = crate::rt::time::timeout(
        deadline,
        protocols::write_payload(&mut send_stream, payload),
    )
    .await;
    let Ok(written) = written else {
        let _ = send_stream.reset(super::endpoint_streams::RESET_STALLED.into());
        return Err(crate::error::Error::ResponseTimeout);
    };
    written?;
    send_stream
        .finish()
        .map_err(|e| crate::error::Error::Transport(format!("failed to finish stream: {e}")))
}

/// Read a reply on its request's stream, stopping the stream when its length
/// exceeds `max_message`, as admission does for a reply stream of its own.
async fn read_reply<T: serde::de::DeserializeOwned>(
    recv: &mut iroh::endpoint::RecvStream,
    max_message: usize,
) -> crate::error::Result<T> {
    let len = protocols::read_length(recv).await?;
    if len > max_message {
        let _ = recv.stop(super::endpoint_streams::RESET_MESSAGE_TOO_LARGE.into());
        return Err(crate::error::Error::Codec(format!(
            "reply too large: {len} bytes exceeds limit of {max_message} bytes"
        )));
    }
    protocols::decode(protocols::read_body(recv, len).await?)
}

/// Send a message without expecting a response.
///
/// Keeps the connection alive until the peer closes their stream, ensuring
/// the message is received before CONNECTION_CLOSE is sent.
pub(super) async fn handle_fire_and_forget<T: serde::Serialize>(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    tag: &[u8],
    msg: &T,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    admission: &PeerAdmission,
) -> crate::error::Result<()> {
    send_one_way_message(endpoint, peer_id, tag, msg, direct_addr, cache, admission).await
}

/// Send a CAR request and emit the response as a transport event.
///
/// Unlike generic fire-and-forget messages, CAR requests expect the peer to
/// stream raw CAR bytes back on the same bidirectional stream. We must consume
/// that response here; otherwise the remote writer sees a broken stream and the
/// caller never receives a `CarFetchResponse`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_car_request_response(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    root_cid: cid::Cid,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    event_tx: &DispatchSender<TransportEvent<iroh::endpoint::SendStream>>,
    admission: &PeerAdmission,
    fetch_stats: &FetchStats,
) -> crate::error::Result<()> {
    let mut timer = fetch_stats.start(peer_id);
    let result = request_car_response(
        endpoint,
        peer_id,
        root_cid,
        direct_addr,
        cache,
        event_tx,
        admission,
        &mut timer,
    )
    .await;
    timer.finish(match &result {
        Ok(outcome) => *outcome,
        Err(crate::error::Error::ResponseTimeout) => FetchOutcome::TimedOut,
        Err(_) => FetchOutcome::Failed,
    });
    result.map(|_| ())
}

#[allow(clippy::too_many_arguments)]
async fn request_car_response(
    endpoint: &Endpoint,
    peer_id: &PeerId,
    root_cid: cid::Cid,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    event_tx: &DispatchSender<TransportEvent<iroh::endpoint::SendStream>>,
    admission: &PeerAdmission,
    timer: &mut FetchTimer,
) -> crate::error::Result<FetchOutcome> {
    let connection = connect_with_cache(endpoint, peer_id, direct_addr, cache, admission).await?;
    let mut request = CarFetchRequest::full_dag(root_cid);
    let mut pages = 0usize;
    loop {
        let (mut send, mut recv) =
            match open_tagged_stream(&connection, peer_id, protocols::STREAM_CAR).await {
                Ok(streams) => streams,
                Err(error) => {
                    evict_if_closed(cache, peer_id, &connection);
                    return Err(error);
                }
            };

        if let Err(error) = protocols::write_message(&mut send, &request).await {
            evict_if_closed(cache, peer_id, &connection);
            return Err(error);
        }
        if let Err(error) = send
            .finish()
            .map_err(|e| crate::error::Error::Transport(e.to_string()))
        {
            evict_if_closed(cache, peer_id, &connection);
            return Err(error);
        }

        let response = protocols::read_to_end_observed(&mut recv, protocols::MAX_CAR_SIZE, |len| {
            timer.received(len)
        });
        let read = crate::rt::time::timeout(REQUEST_RESPONSE_TIMEOUT, response).await;
        timer.saw_rtt(selected_path_rtt(&connection));
        let car_data = match read {
            Ok(Ok(car_data)) => car_data,
            Ok(Err(error)) => {
                evict_if_closed(cache, peer_id, &connection);
                return Err(error);
            }
            Err(_) => {
                retire_timed_out_connection(cache, peer_id, &connection);
                return Err(crate::error::Error::ResponseTimeout);
            }
        };

        let outcome = car_reply_outcome(&car_data);
        let continuation = crate::sync::car::decode_car_continuation(&car_data)?;
        if reply_carried_blocks(&car_data) {
            timer.carried_blocks();
        }
        if event_tx
            .send(TransportEvent::CarFetchResponse {
                query_id: None,
                peer_id: peer_id.clone(),
                root_cid,
                car_data,
            })
            .await
            .is_err()
        {
            warn!("Event channel closed, cannot emit CarFetchResponse");
        }

        if continuation.is_empty() || !matches!(outcome, FetchOutcome::Success) {
            return Ok(outcome);
        }
        pages += 1;
        if pages >= crate::sync::car::CAR_MAX_REPLY_PAGES {
            return Err(crate::error::Error::Transport(format!(
                "CAR fetch for {root_cid} exceeded its continuation limit"
            )));
        }
        request = CarFetchRequest {
            max_depth: request.max_depth,
            ..CarFetchRequest::selective_dag(root_cid, continuation)
        }
        .with_haves(request.have_cids.clone());
    }
}

/// How a CAR reply counts in the peer's fetch stats, the way a provider
/// fetch counts it: an empty or header-only reply served nothing.
/// Read only once no provider succeeded, when `failures` holds one entry per
/// provider: a panicked task or any non-busy failure means the providers are
/// not all just saturated.
fn every_provider_shed(failures: &[CarFetchAttempt]) -> bool {
    !failures.is_empty()
        && failures
            .iter()
            .all(|attempt| matches!(attempt.outcome, CarFetchOutcome::Busy))
}

fn car_reply_outcome(car_data: &[u8]) -> FetchOutcome {
    if car_data.is_empty() {
        FetchOutcome::Failed
    } else if crate::sync::car::is_car_busy(car_data) {
        FetchOutcome::Busy
    } else if crate::sync::car::decode_car_oversized(car_data)
        .is_ok_and(|notices| !notices.is_empty())
    {
        FetchOutcome::Partial
    } else if crate::sync::car::car_has_any_block(car_data) {
        FetchOutcome::Success
    } else {
        FetchOutcome::Failed
    }
}

/// Whether a CAR reply delivered a block, for the provider's useful share: an
/// empty, busy or header-only reply did not, and a size-limit notice did only
/// when it also carries a block. `car_has_any_block` alone reads a body it
/// cannot parse as carrying one.
fn reply_carried_blocks(car_data: &[u8]) -> bool {
    matches!(
        car_reply_outcome(car_data),
        FetchOutcome::Success | FetchOutcome::Partial
    ) && crate::sync::car::car_has_any_block(car_data)
}

/// Try to fetch CAR blocks from a single provider.
///
/// Returns a provider outcome so the caller can aggregate useful diagnostics.
#[allow(clippy::too_many_arguments)]
async fn try_fetch_from_provider(
    endpoint: &Endpoint,
    query_id: QueryId,
    provider: &PeerId,
    request: CarFetchRequest,
    direct_addr: Option<std::net::SocketAddr>,
    cache: &ConnectionCache,
    event_tx: &DispatchSender<TransportEvent<iroh::endpoint::SendStream>>,
    admission: &PeerAdmission,
    timer: &mut FetchTimer,
    continuation: &mut Vec<cid::Cid>,
) -> CarFetchAttempt {
    // Per-provider CAR failures log at debug — the caller aggregates per-DAG
    // outcomes into a single WARN via BlockSyncComplete (see issue #858).
    if let Err(error) = parse_endpoint_id(provider) {
        debug!(
            provider = %provider,
            error = %error,
            "CAR fetch: invalid provider peer ID"
        );
        return CarFetchAttempt {
            provider: provider.clone(),
            outcome: CarFetchOutcome::InvalidPeerId(error.to_string()),
        };
    }

    let connection =
        match connect_with_cache(endpoint, provider, direct_addr, cache, admission).await {
            Ok(conn) => conn,
            Err(e) => {
                debug!(
                    provider = %provider,
                    root = %request.root_cid,
                    recursive = request.recursive,
                    requested_count = request.wanted_cids.len(),
                    error = %e,
                    "CAR fetch: connection failed"
                );
                return CarFetchAttempt {
                    provider: provider.clone(),
                    outcome: CarFetchOutcome::ConnectFailed(e.to_string()),
                };
            }
        };

    let (mut send, mut recv) =
        match open_tagged_stream(&connection, provider, protocols::STREAM_CAR).await {
            Ok(streams) => streams,
            Err(e) => {
                evict_if_closed(cache, provider, &connection);
                debug!(
                    provider = %provider,
                    root = %request.root_cid,
                    error = %e,
                    "CAR fetch: open_bi failed"
                );
                return CarFetchAttempt {
                    provider: provider.clone(),
                    outcome: CarFetchOutcome::OpenBiFailed(e.to_string()),
                };
            }
        };

    if let Err(e) = protocols::write_message(&mut send, &request).await {
        evict_if_closed(cache, provider, &connection);
        debug!(
            provider = %provider,
            root = %request.root_cid,
            error = %e,
            "CAR fetch: write_message failed"
        );
        return CarFetchAttempt {
            provider: provider.clone(),
            outcome: CarFetchOutcome::WriteFailed(e.to_string()),
        };
    }
    if let Err(e) = send.finish() {
        evict_if_closed(cache, provider, &connection);
        debug!(
            provider = %provider,
            root = %request.root_cid,
            error = %e,
            "CAR fetch: finish stream failed"
        );
        return CarFetchAttempt {
            provider: provider.clone(),
            outcome: CarFetchOutcome::WriteFailed(e.to_string()),
        };
    }

    debug!(
        provider = %provider,
        root = %request.root_cid,
        recursive = request.recursive,
        requested_count = request.wanted_cids.len(),
        "CAR fetch: request sent, waiting for response"
    );

    let response =
        protocols::read_to_end_observed(&mut recv, 64 * 1024 * 1024, |len| timer.received(len));
    let read = crate::rt::time::timeout(REQUEST_RESPONSE_TIMEOUT, response).await;
    timer.saw_rtt(selected_path_rtt(&connection));
    let car_data = match read {
        Ok(Ok(data)) => data,
        Ok(Err(e)) => {
            evict_if_closed(cache, provider, &connection);
            debug!(
                provider = %provider,
                root = %request.root_cid,
                error = %e,
                "CAR fetch: read response failed"
            );
            return CarFetchAttempt {
                provider: provider.clone(),
                outcome: CarFetchOutcome::ReadFailed(e.to_string()),
            };
        }
        Err(_) => {
            retire_timed_out_connection(cache, provider, &connection);
            debug!(
                provider = %provider,
                root = %request.root_cid,
                recursive = request.recursive,
                requested_count = request.wanted_cids.len(),
                timeout_secs = REQUEST_RESPONSE_TIMEOUT.as_secs(),
                "CAR fetch: response timed out"
            );
            return CarFetchAttempt {
                provider: provider.clone(),
                outcome: CarFetchOutcome::ResponseTimedOut,
            };
        }
    };

    if car_data.is_empty() {
        debug!(
            provider = %provider,
            root = %request.root_cid,
            "CAR fetch: empty response"
        );
        // Surface the empty response to the coordinator so it can increment
        // the car_empty_responses diagnostic. Still counts as a provider
        // failure for the aggregation in handle_block_sync (issue #858).
        let _ = event_tx
            .send(TransportEvent::CarFetchResponse {
                query_id: Some(query_id),
                peer_id: provider.clone(),
                root_cid: request.root_cid,
                car_data: Vec::new(),
            })
            .await;
        return CarFetchAttempt {
            provider: provider.clone(),
            outcome: CarFetchOutcome::EmptyResponse,
        };
    }

    // Distinguish a header-only CAR (server's "no blocks" signal) from a
    // usable fetch. The coordinator still needs the bytes so it can count
    // car_empty_responses, but the aggregation in `handle_block_sync` must
    // treat a header-only response as a provider miss — otherwise the final
    // "none returned usable blocks" WARN is suppressed when every provider
    // replies empty (issue #858 review round 3).
    let has_blocks = crate::sync::car::car_has_any_block(&car_data);
    if reply_carried_blocks(&car_data) {
        timer.carried_blocks();
    }
    let busy = crate::sync::car::is_car_busy(&car_data);
    let has_notices =
        crate::sync::car::decode_car_oversized(&car_data).is_ok_and(|notices| !notices.is_empty());
    *continuation = match crate::sync::car::decode_car_continuation(&car_data) {
        Ok(continuation) => continuation,
        Err(error) => {
            let _ = event_tx
                .send(TransportEvent::CarFetchResponse {
                    query_id: Some(query_id),
                    peer_id: provider.clone(),
                    root_cid: request.root_cid,
                    car_data,
                })
                .await;
            return CarFetchAttempt {
                provider: provider.clone(),
                outcome: CarFetchOutcome::ReadFailed(error.to_string()),
            };
        }
    };

    debug!(
        provider = %provider,
        root = %request.root_cid,
        recursive = request.recursive,
        requested_count = request.wanted_cids.len(),
        car_bytes = car_data.len(),
        has_blocks,
        "CAR fetch: response received"
    );

    if event_tx
        .send(TransportEvent::CarFetchResponse {
            query_id: Some(query_id),
            peer_id: provider.clone(),
            root_cid: request.root_cid,
            car_data,
        })
        .await
        .is_err()
    {
        warn!("Event channel closed, cannot emit CarFetchResponse");
        return CarFetchAttempt {
            provider: provider.clone(),
            outcome: CarFetchOutcome::EventChannelClosed,
        };
    }
    CarFetchAttempt {
        provider: provider.clone(),
        outcome: if busy {
            CarFetchOutcome::Busy
        } else if has_notices {
            CarFetchOutcome::SizeLimited
        } else if has_blocks {
            CarFetchOutcome::Success
        } else {
            CarFetchOutcome::HeaderOnlyCar
        },
    }
}

#[derive(Clone)]
pub(super) struct BlockSyncResources {
    edge: edge::Edge,
    endpoint: Endpoint,
    peer_map: Arc<SharedPeerMap>,
    connection_cache: ConnectionCache,
    event_tx: DispatchSender<TransportEvent<iroh::endpoint::SendStream>>,
    admission: Arc<PeerAdmission>,
    fetch_stats: Arc<FetchStats>,
}

impl BlockSyncResources {
    pub(super) fn new(
        edge: edge::Edge,
        endpoint: Endpoint,
        peer_map: Arc<SharedPeerMap>,
        connection_cache: ConnectionCache,
        event_tx: DispatchSender<TransportEvent<iroh::endpoint::SendStream>>,
        admission: Arc<PeerAdmission>,
        fetch_stats: Arc<FetchStats>,
    ) -> Self {
        Self {
            edge,
            endpoint,
            peer_map,
            connection_cache,
            event_tx,
            admission,
            fetch_stats,
        }
    }
}

/// CAR-based block sync: fetch blocks from providers concurrently.
///
/// Full-DAG requests are recursive from the root; partial recovery requests
/// recurse only from the known missing frontier. The responder's shared
/// block/byte caps bound that descendant closure, and a truncated response is
/// resumed from the recomputed frontier by the same receiver owner.
pub(super) async fn handle_block_sync(
    resources: BlockSyncResources,
    query_id: QueryId,
    root: cid::Cid,
    providers: Vec<PeerId>,
    missing: Vec<cid::Cid>,
    max_depth: Option<u32>,
    haves: Vec<cid::Cid>,
) {
    use edge::TaskSet;

    if !missing.is_empty() {
        debug!(
            root = %root,
            missing_count = missing.len(),
            "Block sync requested with {} missing CIDs",
            missing.len()
        );
    }

    let request = if missing.is_empty() {
        CarFetchRequest::full_dag(root)
    } else {
        CarFetchRequest {
            max_depth,
            ..CarFetchRequest::selective_dag(root, missing.clone())
        }
        .with_haves(haves)
    };

    let BlockSyncResources {
        edge,
        endpoint,
        peer_map,
        connection_cache,
        event_tx,
        admission,
        fetch_stats,
    } = resources;

    let mut tasks: TaskSet<CarFetchAttempt> = TaskSet::new(edge);

    for provider in &providers {
        let endpoint = endpoint.clone();
        let peer_map = Arc::clone(&peer_map);
        let connection_cache = Arc::clone(&connection_cache);
        let event_tx = event_tx.clone();
        let admission = Arc::clone(&admission);
        let provider = provider.clone();
        let request = request.clone();
        let mut timer = fetch_stats.start(&provider);
        tasks.spawn(crate::rt::compat(async move {
            let direct_addr = super::endpoint::peer_direct_addr(&peer_map, &provider);
            let mut request = request;
            let mut pages = 0usize;
            let attempt = loop {
                let mut continuation = Vec::new();
                let attempt = try_fetch_from_provider(
                    &endpoint,
                    query_id,
                    &provider,
                    request.clone(),
                    direct_addr,
                    &connection_cache,
                    &event_tx,
                    &admission,
                    &mut timer,
                    &mut continuation,
                )
                .await;
                if continuation.is_empty() || !attempt.outcome.is_success() {
                    break attempt;
                }
                pages += 1;
                if pages >= crate::sync::car::CAR_MAX_REPLY_PAGES {
                    break CarFetchAttempt {
                        provider: provider.clone(),
                        outcome: CarFetchOutcome::ReadFailed(
                            "CAR continuation limit exceeded".into(),
                        ),
                    };
                }
                request = CarFetchRequest {
                    max_depth: request.max_depth,
                    ..CarFetchRequest::selective_dag(request.root_cid, continuation)
                }
                .with_haves(request.have_cids.clone());
            };
            timer.finish(attempt.outcome.fetch_outcome());
            attempt
        }));
    }

    let mut any_success = false;
    let mut size_limited = false;
    let mut failures = Vec::new();
    let provider_count = providers.len();
    let kind = if missing.is_empty() {
        "full-dag"
    } else {
        "selective"
    };

    while let Some(task) = tasks.join_next().await {
        match task {
            Ok(attempt) if attempt.outcome.is_success() => {
                any_success = true;
                tasks.abort_all();
                break;
            }
            Ok(attempt) => {
                size_limited |= matches!(attempt.outcome, CarFetchOutcome::SizeLimited);
                failures.push(attempt);
            }
            Err(e) => {
                debug!("Block sync task panicked: {}", e);
                failures.push(CarFetchAttempt {
                    provider: PeerId::new("task".to_string()),
                    outcome: CarFetchOutcome::ReadFailed(format!("join_error: {e}")),
                });
            }
        }
    }

    let error = if any_success {
        None
    } else {
        let missing_summary = if missing.is_empty() {
            String::new()
        } else {
            format!("; missing_sample=[{}]", summarize_cid_sample(&missing))
        };
        Some(format!(
            "{} CAR fetch failed: {} provider(s) tried, none returned usable blocks (root={}); outcomes=[{}]{}",
            kind,
            provider_count,
            root,
            summarize_car_fetch_attempts(&failures),
            missing_summary,
        ))
    };

    // A usable response completes from the coordinator only after its blocks
    // are durable. An independent success event can otherwise overtake the
    // concurrently dispatched CAR response. Failures have no useful response
    // payload to order behind and retain the aggregate completion event.
    // Size notices also complete at ingestion; do not overwrite that result
    // with a generic failure or cancel another provider that can still help.
    if !any_success
        && !size_limited
        && event_tx
            .send(TransportEvent::BlockSyncComplete {
                query_id,
                success: false,
                cause: Some(aggregate_failure_cause(&failures)),
                error,
                provider_busy: every_provider_shed(&failures),
            })
            .await
            .is_err()
    {
        warn!("Event channel closed, cannot emit BlockSyncComplete");
    }
}

#[cfg(test)]
#[path = "../../tests/unit/iroh_car_size.rs"]
mod car_size_tests;

#[cfg(test)]
#[path = "../../tests/unit/iroh_block_sync_depth.rs"]
mod block_sync_depth_tests;

#[cfg(test)]
mod tests {
    use super::super::endpoint_config::AllowlistState;
    use super::*;
    use multihash_codetable::{Code, MultihashDigest};

    fn peer_id(label: &[u8]) -> PeerId {
        let hash = Code::Sha2_256.digest(label);
        let cid = cid::Cid::new_v1(0x71, hash);
        PeerId::new(cid.to_string())
    }

    fn cid(label: &[u8]) -> cid::Cid {
        let hash = Code::Sha2_256.digest(label);
        cid::Cid::new_v1(0x71, hash)
    }

    #[test]
    fn a_car_reply_counts_only_when_it_carries_blocks() {
        use crate::sync::car::{encode_car, encode_car_response};
        let root = cid(b"root");
        assert_eq!(car_reply_outcome(&[]), FetchOutcome::Failed);
        assert!(
            !reply_carried_blocks(&[]),
            "an empty reply delivered nothing"
        );
        let header_only = encode_car(&[root], &[]).unwrap();
        assert_eq!(car_reply_outcome(&header_only), FetchOutcome::Failed);
        assert!(!reply_carried_blocks(&header_only));
        let with_block = encode_car(&[root], &[(&root, b"block".as_slice())]).unwrap();
        assert_eq!(car_reply_outcome(&with_block), FetchOutcome::Success);
        assert!(reply_carried_blocks(&with_block));
        let size_limited = encode_car_response(&[root], &[], &[(root, 1 << 30)]).unwrap();
        assert_eq!(car_reply_outcome(&size_limited), FetchOutcome::Partial);
        assert!(!reply_carried_blocks(&size_limited));
        let child = cid(b"child");
        let size_limited_with_block = encode_car_response(
            &[root],
            &[(&root, b"block".as_slice())],
            &[(child, 1 << 30)],
        )
        .unwrap();
        assert_eq!(
            car_reply_outcome(&size_limited_with_block),
            FetchOutcome::Partial
        );
        assert!(
            reply_carried_blocks(&size_limited_with_block),
            "only a notice that carries a block feeds the useful share"
        );
        let busy = crate::sync::car::encode_car_busy(&root).unwrap();
        assert_eq!(car_reply_outcome(&busy), FetchOutcome::Busy);
        assert!(!reply_carried_blocks(&busy));
    }

    #[test]
    fn provider_busy_only_when_every_provider_shed() {
        use CarFetchOutcome::{Busy, HeaderOnlyCar};
        let join_error = || CarFetchOutcome::ReadFailed("join_error: panicked".to_string());
        let cases = [
            (vec![Busy, Busy], true),
            (vec![Busy, HeaderOnlyCar], false),
            (vec![Busy, join_error()], false),
            (vec![], false),
        ];
        for (outcomes, busy) in cases {
            let label = format!("{outcomes:?}");
            let failures: Vec<_> = outcomes
                .into_iter()
                .enumerate()
                .map(|(i, outcome)| CarFetchAttempt {
                    provider: PeerId::new(format!("p{i}")),
                    outcome,
                })
                .collect();
            assert_eq!(every_provider_shed(&failures), busy, "{label}");
        }
    }

    #[test]
    fn summarize_car_fetch_attempts_includes_provider_and_reason() {
        let attempts = vec![
            CarFetchAttempt {
                provider: peer_id(b"provider-a"),
                outcome: CarFetchOutcome::HeaderOnlyCar,
            },
            CarFetchAttempt {
                provider: peer_id(b"provider-b"),
                outcome: CarFetchOutcome::ConnectFailed("timeout".into()),
            },
        ];

        let summary = summarize_car_fetch_attempts(&attempts);

        assert!(summary.contains("header_only_car"));
        assert!(summary.contains("connect_failed(timeout)"));
        assert!(summary.contains(&attempts[0].provider.to_string()));
        assert!(summary.contains(&attempts[1].provider.to_string()));
    }

    #[test]
    fn a_timed_out_provider_is_reported_as_a_timeout_not_a_refusal() {
        let attempt = |outcome| CarFetchAttempt {
            provider: peer_id(b"provider"),
            outcome,
        };
        let cases = [
            (
                vec![CarFetchOutcome::ResponseTimedOut],
                FetchFailureCause::TimedOut,
            ),
            (
                vec![CarFetchOutcome::EmptyResponse],
                FetchFailureCause::Refused,
            ),
            (
                vec![CarFetchOutcome::HeaderOnlyCar],
                FetchFailureCause::NoBlocks,
            ),
            (
                vec![CarFetchOutcome::ReadFailed("reset".into())],
                FetchFailureCause::Error,
            ),
            (
                vec![
                    CarFetchOutcome::EmptyResponse,
                    CarFetchOutcome::ResponseTimedOut,
                ],
                FetchFailureCause::TimedOut,
            ),
            (vec![], FetchFailureCause::Error),
        ];
        for (outcomes, expected) in cases {
            let attempts: Vec<_> = outcomes.into_iter().map(attempt).collect();
            assert_eq!(aggregate_failure_cause(&attempts), expected, "{attempts:?}");
        }
    }

    #[test]
    fn summarize_cid_sample_limits_output() {
        let summary =
            summarize_cid_sample(&[cid(b"a"), cid(b"b"), cid(b"c"), cid(b"d"), cid(b"e")]);

        assert!(summary.contains(&cid(b"a").to_string()));
        assert!(summary.contains(&cid(b"d").to_string()));
        assert!(summary.contains("+1 more"));
    }

    #[nuclei::test]
    async fn a_reply_the_requester_never_reads_is_reset_at_its_deadline() {
        edge::compat(async {
            let requester = localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
            let replier = localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
            let replier_addr = replier.addr();
            let accepted = crate::rt::spawn(edge::compat({
                let replier = replier.clone();
                async move {
                    let connection = replier.accept().await.unwrap().await.unwrap();
                    let (send, mut recv) = connection.accept_bi().await.unwrap();
                    recv.read_exact(&mut [0u8]).await.unwrap();
                    (connection, send)
                }
            }));
            let connection = requester
                .connect(replier_addr, protocols::ALPN_MUX)
                .await
                .unwrap();
            let (mut request, mut reply) = connection.open_bi().await.unwrap();
            request.write_all(&[0]).await.unwrap();
            let (_replier_connection, send) = accepted.join().await.unwrap();

            // Larger than any stream window, so the write waits on the requester.
            let payload = vec![0u8; 2 * protocols::MAX_MESSAGE_SIZE];
            let result =
                reply_on_stream(send, &payload, std::time::Duration::from_millis(200)).await;

            assert!(matches!(result, Err(crate::error::Error::ResponseTimeout)));
            let code =
                crate::rt::time::timeout(std::time::Duration::from_secs(5), reply.received_reset())
                    .await
                    .expect("reset reaches the requester")
                    .unwrap();
            assert_eq!(
                code.map(|code| code.into_inner()),
                Some(u64::from(super::super::endpoint_streams::RESET_STALLED))
            );
        })
        .await
    }

    pub(super) async fn localhost_endpoint(alpns: Vec<Vec<u8>>) -> iroh::Endpoint {
        iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .alpns(alpns)
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .expect("bind addr")
            .bind()
            .await
            .expect("bind endpoint")
    }

    /// A revoked peer must not be served a connection this node already has
    /// cached.
    ///
    /// Distinct from the refusal covered in `allowlist_tests`: there the peer
    /// has no known address, so the dial fails on its own and the refusal is
    /// only visible in the error message. Here the connection is already in
    /// the cache, so without the admission check `connect_with_cache` returns
    /// it happily and the caller sends RPC over a revoked peer's live
    /// connection. That is the path the check actually has to cover.
    #[nuclei::test]
    async fn a_revoked_peer_is_not_served_from_the_connection_cache() {
        edge::compat(async {
            let accept_ep = localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
            let dial_ep = localhost_endpoint(vec![]).await;

            let accept_task = crate::rt::spawn(edge::compat({
                let ep = accept_ep.clone();
                async move {
                    let mut held = Vec::new();
                    while let Some(incoming) = ep.accept().await {
                        if let Ok(conn) = incoming.await {
                            held.push(conn);
                        }
                    }
                }
            }));

            let connection = dial_ep
                .connect(accept_ep.addr(), protocols::ALPN_MUX)
                .await
                .expect("connect");
            let peer = PeerId::new(accept_ep.id().to_string());
            let cache = new_connection_cache(GossipHandle::new());
            remember_connection(&cache, &connection);

            let admission = Arc::new(PeerAdmission::new(AllowlistState::AcceptAll));
            admission.revoke(accept_ep.id());

            let refused = connect_with_cache(&dial_ep, &peer, None, &cache, &admission)
                .await
                .expect_err("a revoked peer must not be served from the cache");
            assert!(
                refused.to_string().contains("revoked"),
                "the refusal must name the revocation; got: {refused}"
            );

            accept_task.abort();
        })
        .await
    }

    /// A revoke that lands while a cache with no lifecycle (a fixture's) is
    /// dialing must still close what the dial produced: the recheck after
    /// caching is the same dial-vs-revoke check adoption makes in production.
    #[nuclei::test]
    async fn a_revoke_during_a_dial_without_lifecycle_closes_the_new_connection() {
        edge::compat(async {
            let accept_ep = localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
            let dial_ep = localhost_endpoint(vec![]).await;
            let direct_addr = accept_ep
                .addr()
                .ip_addrs()
                .next()
                .copied()
                .expect("listener direct address");
            let accept_task = crate::rt::spawn(edge::compat({
                let ep = accept_ep.clone();
                async move {
                    let mut held = Vec::new();
                    while let Some(incoming) = ep.accept().await {
                        if let Ok(conn) = incoming.await {
                            held.push(conn);
                        }
                    }
                }
            }));
            let peer = PeerId::new(accept_ep.id().to_string());
            let cache = new_connection_cache(GossipHandle::new());
            let admission = Arc::new(PeerAdmission::new(AllowlistState::AcceptAll));

            let mut dialing = Box::pin(connect_with_cache(
                &dial_ep,
                &peer,
                Some(direct_addr),
                &cache,
                &admission,
            ));
            assert!(
                futures::poll!(dialing.as_mut()).is_pending(),
                "the dial is still in flight"
            );
            assert!(admission.revoke(accept_ep.id()));
            let refused = dialing
                .await
                .expect_err("a revoke during the dial must close what it dialed");
            assert!(
                refused.to_string().contains("raced a revoke"),
                "got: {refused}"
            );
            assert!(cache.connections.get(&accept_ep.id()).is_none());

            accept_task.abort();
        })
        .await
    }

    /// Regression (#1092 review): a peer can hold several live connections —
    /// the one it dialled and the one it accepted. Hanging up must close every
    /// retained handle — closing only the most recent one leaves the others
    /// alive, the connection count never reaches zero, and `PeerDisconnected`
    /// never fires.
    #[nuclei::test]
    async fn close_peer_connections_closes_every_retained_handle() {
        edge::compat(async {
            let accept_ep = localhost_endpoint(vec![b"test/a".to_vec(), b"test/b".to_vec()]).await;
            let dial_ep = localhost_endpoint(vec![]).await;

            let accept_task = crate::rt::spawn(edge::compat({
                let ep = accept_ep.clone();
                async move {
                    let mut held = Vec::new();
                    while let Some(incoming) = ep.accept().await {
                        if let Ok(conn) = incoming.await {
                            held.push(conn);
                        }
                    }
                }
            }));

            let addr = accept_ep.addr();
            let conn_a = dial_ep
                .connect(addr.clone(), b"test/a")
                .await
                .expect("connect a");
            let conn_b = dial_ep.connect(addr, b"test/b").await.expect("connect b");

            let peer_map = Arc::new(SharedPeerMap::new());
            let cache = new_connection_cache(GossipHandle::new());
            let id = accept_ep.id();
            peer_map.increment_connections(id, None, conn_a.clone());
            peer_map.increment_connections(id, None, conn_b.clone());

            close_peer_connections(&peer_map, &cache, &id);

            assert!(
                conn_a.close_reason().is_some(),
                "first retained handle must be closed"
            );
            assert!(
                conn_b.close_reason().is_some(),
                "second retained handle must be closed"
            );

            accept_task.abort();
        })
        .await
    }

    #[nuclei::test]
    async fn response_timeout_closes_and_evicts_the_cached_connection() {
        edge::compat(async {
            let accept_ep = localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
            let dial_ep = localhost_endpoint(vec![]).await;
            let accept_task = crate::rt::spawn(edge::compat({
                let ep = accept_ep.clone();
                async move {
                    let mut held = Vec::new();
                    while let Some(incoming) = ep.accept().await {
                        if let Ok(connection) = incoming.await {
                            held.push(connection);
                        }
                    }
                }
            }));

            let connection = dial_ep
                .connect(accept_ep.addr(), protocols::ALPN_MUX)
                .await
                .expect("connect");
            let peer = PeerId::new(accept_ep.id().to_string());
            let cache = new_connection_cache(GossipHandle::new());
            remember_connection(&cache, &connection);
            assert!(cached_connection(&cache, &peer).unwrap().is_some());

            retire_timed_out_connection(&cache, &peer, &connection);

            assert!(
                connection.close_reason().is_some(),
                "a transport-open connection that missed its response deadline must close"
            );
            assert!(
                cached_connection(&cache, &peer)
                    .expect("read cache")
                    .is_none(),
                "the next request must dial a fresh connection"
            );

            accept_task.abort();
        })
        .await
    }

    #[nuclei::test]
    async fn late_timeout_does_not_evict_a_newer_cached_connection() {
        edge::compat(async {
            let accept_ep = localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
            let dial_ep = localhost_endpoint(vec![]).await;
            let accept_task = crate::rt::spawn(edge::compat({
                let ep = accept_ep.clone();
                async move {
                    let mut held = Vec::new();
                    while let Some(incoming) = ep.accept().await {
                        if let Ok(connection) = incoming.await {
                            held.push(connection);
                        }
                    }
                }
            }));

            let old = dial_ep
                .connect(accept_ep.addr(), protocols::ALPN_MUX)
                .await
                .expect("connect old");
            let newer = dial_ep
                .connect(accept_ep.addr(), protocols::ALPN_MUX)
                .await
                .expect("connect new");
            let peer = PeerId::new(accept_ep.id().to_string());
            let cache = new_connection_cache(GossipHandle::new());
            assert_ne!(old.stable_id(), newer.stable_id());
            remember_connection(&cache, &old);
            remember_connection(&cache, &newer);

            retire_timed_out_connection(&cache, &peer, &old);

            let cached = cached_connection(&cache, &peer)
                .expect("read cache")
                .expect("newer connection remains cached");
            assert_eq!(cached.stable_id(), newer.stable_id());
            assert!(newer.close_reason().is_none());
            assert!(old.close_reason().is_some());

            accept_task.abort();
        })
        .await
    }

    #[nuclei::test]
    async fn a_closed_displaced_restore_spares_a_concurrent_replacement() {
        edge::compat(async {
            let accept_ep = localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
            let dial_ep = localhost_endpoint(vec![]).await;
            let accept_task = crate::rt::spawn(edge::compat({
                let ep = accept_ep.clone();
                async move {
                    let mut held = Vec::new();
                    while let Some(connection) = ep.accept().await {
                        held.push(connection.await.expect("accepted connection"));
                    }
                }
            }));

            let displaced = dial_ep
                .connect(accept_ep.addr(), protocols::ALPN_MUX)
                .await
                .expect("connect displaced");
            let refused = dial_ep
                .connect(accept_ep.addr(), protocols::ALPN_MUX)
                .await
                .expect("connect refused");
            let third = dial_ep
                .connect(accept_ep.addr(), protocols::ALPN_MUX)
                .await
                .expect("connect third");
            let peer = PeerId::new(accept_ep.id().to_string());
            let cache = new_connection_cache(GossipHandle::new());

            remember_connection(&cache, &displaced);
            remember_connection(&cache, &refused);
            remember_connection(&cache, &third);
            displaced.close(0u32.into(), b"closed before restore");
            restore_displaced_connection(&cache, &refused, Some(displaced.clone()));

            let cached = cached_connection(&cache, &peer)
                .expect("read cache")
                .expect("the third connection must remain cached");
            assert_eq!(cached.stable_id(), third.stable_id());
            assert!(third.close_reason().is_none());

            accept_task.abort();
        })
        .await
    }

    #[nuclei::test]
    async fn a_closed_displaced_handle_evicts_the_refused_connection() {
        edge::compat(async {
            let accept_ep = localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
            let accept_task = crate::rt::spawn(edge::compat({
                let ep = accept_ep.clone();
                async move {
                    while let Some(connection) = ep.accept().await {
                        let _ = connection.await.expect("accepted connection");
                    }
                }
            }));

            let dial_ep = localhost_endpoint(vec![]).await;
            let displaced = dial_ep
                .connect(accept_ep.addr(), protocols::ALPN_MUX)
                .await
                .expect("connect displaced");
            let refused = dial_ep
                .connect(accept_ep.addr(), protocols::ALPN_MUX)
                .await
                .expect("connect refused");
            let peer = PeerId::new(accept_ep.id().to_string());
            let endpoint_id = parse_endpoint_id(&peer).expect("parse endpoint id");
            let cache = new_connection_cache(GossipHandle::new());

            displaced.close(0u32.into(), b"closed before restore");
            remember_connection(&cache, &refused);
            restore_displaced_connection(&cache, &refused, Some(displaced.clone()));

            assert!(cache.connections.get(&endpoint_id).is_none());

            accept_task.abort();
        })
        .await
    }

    #[nuclei::test]
    async fn concurrent_requests_share_one_connection_dial() {
        edge::compat(async {
            const CALLERS: usize = 16;

            let accept_ep = localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
            let dial_ep = localhost_endpoint(vec![]).await;
            let direct_addr = accept_ep
                .addr()
                .ip_addrs()
                .next()
                .copied()
                .expect("listener direct address");
            let peer_id = PeerId::new(accept_ep.id().to_string());
            let cache = new_connection_cache(GossipHandle::new());
            let admission = Arc::new(PeerAdmission::new(AllowlistState::AcceptAll));
            let barrier = Arc::new(regolith::sync::Barrier::new(CALLERS));
            let (accepted_tx, mut accepted_rx) = futures::channel::mpsc::unbounded();

            let accept_task = crate::rt::spawn(edge::compat({
                let endpoint = accept_ep.clone();
                async move {
                    let mut held = Vec::new();
                    while let Some(incoming) = endpoint.accept().await {
                        if let Ok(connection) = incoming.await {
                            held.push(connection);
                            let _ = accepted_tx.unbounded_send(());
                        }
                    }
                }
            }));

            let mut callers = crate::rt::JoinSet::new();
            for _ in 0..CALLERS {
                let endpoint = dial_ep.clone();
                let peer_id = peer_id.clone();
                let cache = Arc::clone(&cache);
                let admission = Arc::clone(&admission);
                let barrier = Arc::clone(&barrier);
                callers.spawn(edge::compat(async move {
                    barrier.wait().await;
                    connect_with_cache(&endpoint, &peer_id, Some(direct_addr), &cache, &admission)
                        .await
                        .expect("shared connection")
                }));
            }

            while let Some(result) = callers.join_next().await {
                result.expect("dial task");
            }

            crate::rt::time::timeout(std::time::Duration::from_secs(1), accepted_rx.recv())
                .await
                .expect("receiver accepted the connection")
                .expect("accept observer remained open");
            assert!(
                crate::rt::time::timeout(std::time::Duration::from_millis(100), accepted_rx.recv())
                    .await
                    .is_err(),
                "one peer/ALPN key must establish only one transport connection"
            );

            accept_task.abort();
        })
        .await
    }
}

#[cfg(test)]
#[path = "../../tests/iroh/shared_connection.rs"]
mod shared_connection_tests;

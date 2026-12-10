//! The node's stream carriers to its hubs: the WebSocket and TCP dials.
//!
//! A node reaches a hub it names over UDP, and, when the hub's ticket names
//! a stream carrier, over a stream pinc frames itself: a WebSocket
//! (`ws://`/`wss://`, [`pinc::CarrierKind::Ws`]) or a plain TCP one
//! (`tcp://`, [`pinc::CarrierKind::Tcp`]). The dial is this node's work: the
//! TCP connect, the RFC 6455 upgrade of a WebSocket and, for the addresses
//! an `wss://` ticket named, the TLS handshake with the system's roots plus
//! the certificate `--pinc-hub-ca` names. A TCP carrier needs the connect
//! alone.
//!
//! No carrier is dialled for a hub that names only UDP, and no peer is ever
//! dialled here: these carriers go to hubs.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rapidhash::RapidHashSet;

use net::tls::{ClientConfig, ServerName, TlsConnector};

use super::carrier_stream::{client_upgrade, set_nodelay, CarrierStream, HANDSHAKE_TIMEOUT};
use super::{Error, Result};

/// How long a dial may take: the TCP connect, the TLS handshake and the
/// upgrade together. A hub that does not answer in this time is unreachable,
/// and pinc redials.
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);

/// What the node knows about its `wss://` hubs: the addresses an `wss://`
/// ticket named, and the client configuration they are dialled with.
pub(super) struct HubTls {
    config: Arc<ClientConfig>,
    wss: RapidHashSet<SocketAddr>,
}

impl HubTls {
    /// The TLS side of a node's carriers, or `None` when no hub ticket named
    /// `wss://` (then every carrier is in the clear and no root is read).
    ///
    /// The system's roots load off this thread inside `client_config_with`,
    /// so this is async and runs before the node's first dial.
    pub(super) async fn build(
        ca: Option<&std::path::Path>,
        wss: RapidHashSet<SocketAddr>,
    ) -> Result<Option<Self>> {
        if wss.is_empty() {
            return Ok(None);
        }
        let config = net::tls::client_config_with(ca)
            .await
            .map_err(|error| Error::HubCa(error.to_string()))?;
        Ok(Some(Self { config, wss }))
    }

    /// Whether `addr` is one an `wss://` ticket named.
    fn is_tls(&self, addr: SocketAddr) -> bool {
        self.wss.contains(&addr)
    }
}

/// Open a carrier to `relay`: its `tcp` address as a plain stream, or its
/// `ws` address as a WebSocket over TLS when the ticket that named it said
/// `wss://`.
pub(super) async fn dial_carrier(
    relay: &pinc::Relay,
    kind: pinc::CarrierKind,
    tls: Option<&HubTls>,
) -> io::Result<CarrierStream> {
    let (addr, secure) = match kind {
        pinc::CarrierKind::Tcp => {
            let Some(addr) = relay.tcp else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the hub names no TCP address",
                ));
            };
            (addr, None)
        }
        pinc::CarrierKind::Ws => {
            let Some(addr) = relay.ws else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the hub names no WebSocket address",
                ));
            };
            (addr, tls.filter(|tls| tls.is_tls(addr)))
        }
        pinc::CarrierKind::WsMessages => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "this node opens byte-stream WebSocket carriers, not whole messages",
            ));
        }
    };
    match nuclei::time::timeout(DIAL_TIMEOUT, connect(addr, kind, secure)).await {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(error)) => {
            tracing::debug!(%error, %addr, "a hub's carrier could not be opened");
            Err(error)
        }
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the hub's carrier dial timed out",
        )),
    }
}

async fn connect(
    addr: SocketAddr,
    kind: pinc::CarrierKind,
    tls: Option<&HubTls>,
) -> io::Result<CarrierStream> {
    let socket = nuclei::net::TcpStream::connect(addr).await?;
    set_nodelay(&socket);
    // A TCP carrier is pinc's own framing over the bare stream: nothing to
    // upgrade, and no TLS in front of it.
    if kind == pinc::CarrierKind::Tcp {
        return Ok(CarrierStream::plain(socket));
    }
    let stream = match tls {
        None => CarrierStream::plain(socket),
        Some(HubTls { config, .. }) => {
            let name = ServerName::try_from(addr.ip().to_string())
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
            let connector = TlsConnector::from(Arc::clone(config));
            match nuclei::time::timeout(HANDSHAKE_TIMEOUT, connector.connect(name, socket)).await {
                Ok(Ok(stream)) => CarrierStream::client_tls(stream),
                Ok(Err(error)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        format!("the hub's TLS handshake failed: {error}"),
                    ));
                }
                Err(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the hub's TLS handshake timed out",
                    ));
                }
            }
        }
    };
    let host = match addr.port() {
        443 => addr.ip().to_string(),
        port => format!("{}:{port}", addr.ip()),
    };
    match nuclei::time::timeout(HANDSHAKE_TIMEOUT, client_upgrade(&stream, &host)).await {
        Ok(result) => result?,
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the hub answered no WebSocket upgrade in time",
            ));
        }
    }
    Ok(stream)
}

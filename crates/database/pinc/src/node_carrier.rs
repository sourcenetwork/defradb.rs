//! The node's stream carriers to its hubs: the WebSocket dial.
//!
//! A node reaches a hub it names over UDP, and, when the hub's ticket names
//! a WebSocket carrier (`ws://` or `wss://`), over a stream pinc frames
//! itself ([`pinc::CarrierKind::Ws`]). The dial is this node's work: the TCP
//! connect, the RFC 6455 upgrade and, for the addresses an `wss://` ticket
//! named, the TLS handshake with the system's roots plus the certificate
//! `--pinc-hub-ca` names.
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

/// Open a carrier to `relay`: its `ws` address as a WebSocket, over TLS when
/// the ticket that named it said `wss://`, or its `tcp` address as a plain
/// TCP stream that pinc frames itself.
pub(super) async fn dial_websocket(
    relay: &pinc::Relay,
    kind: pinc::CarrierKind,
    tls: Option<&HubTls>,
) -> io::Result<CarrierStream> {
    let dialed = match kind {
        pinc::CarrierKind::Tcp => match relay.tcp {
            Some(addr) => nuclei::time::timeout(DIAL_TIMEOUT, connect_tcp(addr)).await,
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the hub names no TCP address",
                ))
            }
        },
        // A browser's whole-message WebSocket: this host serves byte streams
        // only (sourcenetwork/pinc#787).
        pinc::CarrierKind::WsMessages => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "this node opens byte-stream WebSocket carriers, not whole messages",
            ))
        }
        pinc::CarrierKind::Ws => {
            let Some(addr) = relay.ws else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the hub names no WebSocket address",
                ));
            };
            let secure = tls.filter(|tls| tls.is_tls(addr));
            nuclei::time::timeout(DIAL_TIMEOUT, connect(addr, secure)).await
        }
    };
    match dialed {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the hub's carrier dial timed out",
        )),
    }
}

/// A plain TCP carrier: the stream to `addr`, with nothing above it, since
/// pinc frames a `CarrierKind::Tcp` stream itself.
async fn connect_tcp(addr: SocketAddr) -> io::Result<CarrierStream> {
    let socket = nuclei::net::TcpStream::connect(addr).await?;
    set_nodelay(&socket);
    Ok(CarrierStream::plain(socket))
}

async fn connect(addr: SocketAddr, tls: Option<&HubTls>) -> io::Result<CarrierStream> {
    let socket = nuclei::net::TcpStream::connect(addr).await?;
    set_nodelay(&socket);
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

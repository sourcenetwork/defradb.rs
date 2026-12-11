//! Opens a client connection for the pool: a name looked up, a nuclei
//! socket connected, TLS negotiated (HTTP/2 or HTTP/1.1 by ALPN, HTTP/1.1
//! alone without the `http2` feature), through the system's proxy when one
//! applies.

#[cfg(feature = "client")]
use std::future::{poll_fn, Future};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
#[cfg(feature = "client")]
use std::pin::Pin;
#[cfg(feature = "client")]
use std::sync::Arc;
#[cfg(feature = "client")]
use std::task::{Context, Poll};
use std::time::Duration;

use http::Uri;
#[cfg(feature = "client")]
use hyper_util::client::legacy::connect::proxy::Tunnel;
#[cfg(feature = "client")]
use hyper_util::client::proxy::matcher::Matcher;
use nuclei::net::TcpStream;
use rustls::pki_types::ServerName;
#[cfg(feature = "client")]
use tower_service::Service;

#[cfg(feature = "client")]
use crate::stream::Conn;
use crate::stream::{ClientStream, Stream};
use crate::tls::{ClientTls, LazyTls, TlsConnector};
use crate::ConnectError;

pub(crate) mod error;

/// How long the connects to the first address's family run alone before
/// the other family's start beside them: hyper's connector's default, so a
/// host whose IPv6 route drops packets connects over IPv4 after this, not
/// after the system's connect timeout.
const FALLBACK_DELAY: Duration = Duration::from_millis(300);

/// Boxed future returned by [`Resolve::resolve`].
#[cfg(feature = "client")]
pub type ResolveFuture<E> = Pin<Box<dyn Future<Output = Result<Vec<SocketAddr>, E>> + Send>>;

/// Resolves a host name and port to socket addresses for an HTTP client.
#[cfg(feature = "client")]
pub trait Resolve: Send + Sync {
    type Error;

    fn resolve(&self, host: String, port: u16) -> ResolveFuture<Self::Error>;
}

/// A connection to `uri`'s host on a nuclei socket, for a protocol spoken
/// over it directly (a WebSocket): TLS with the system's root certificates
/// for `https` and `wss`, HTTP/1.1 offered by ALPN, no proxy.
pub async fn connect(uri: &Uri) -> crate::Result<ClientStream> {
    let tls = LazyTls::new(ClientTls {
        alpn: vec![b"http/1.1".to_vec()],
        ..ClientTls::default()
    });
    let connector = Connector {
        tls,
        connect_timeout: None,
        tcp_keepalive: TcpKeepaliveConfig::default(),
        #[cfg(feature = "client")]
        proxies: None,
        #[cfg(feature = "client")]
        resolver: None,
    };
    Ok(ClientStream(connector.connect_direct(uri).await?.0))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TcpKeepaliveConfig {
    pub(crate) idle: Option<Duration>,
    pub(crate) interval: Option<Duration>,
    pub(crate) retries: Option<u32>,
}

impl TcpKeepaliveConfig {
    fn apply(&self, stream: &std::net::TcpStream) -> io::Result<()> {
        if self.idle.is_none() && self.interval.is_none() && self.retries.is_none() {
            return Ok(());
        }
        let mut keepalive = socket2::TcpKeepalive::new();
        if let Some(idle) = self.idle {
            keepalive = keepalive.with_time(idle);
        }
        if let Some(interval) = self.interval {
            keepalive = keepalive.with_interval(interval);
        }
        if let Some(retries) = self.retries {
            keepalive = keepalive.with_retries(retries);
        }
        socket2::SockRef::from(stream).set_tcp_keepalive(&keepalive)
    }
}

#[derive(Clone)]
pub(crate) struct Connector {
    /// The TLS client, built on the first TLS dial; HTTPS fails with why it
    /// could not be built.
    pub(crate) tls: LazyTls,
    pub(crate) connect_timeout: Option<Duration>,
    pub(crate) tcp_keepalive: TcpKeepaliveConfig,
    #[cfg(feature = "client")]
    pub(crate) proxies: Option<Arc<Matcher>>,
    #[cfg(feature = "client")]
    pub(crate) resolver: Option<Arc<dyn Resolve<Error = io::Error>>>,
}

#[cfg(feature = "client")]
impl Service<Uri> for Connector {
    type Response = Conn;
    type Error = ConnectError;
    type Future = Pin<Box<dyn Future<Output = Result<Conn, ConnectError>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let connector = self.clone();
        Box::pin(async move { connector.connect(dst).await })
    }
}

impl Connector {
    async fn connect_direct(self, dst: &Uri) -> Result<(Stream, bool), ConnectError> {
        // Prepare TLS before opening the socket that carries it, so a slow
        // first load of the system roots cannot outlast the server's
        // handshake deadline on an already open connection.
        let tls = match is_https(dst) {
            true => Some(self.tls.get().await?),
            false => None,
        };
        let stream = self.socket(dst).await?;
        match tls {
            Some(connector) => Self::tls_stream(connector, stream, dst).await,
            None => Ok((stream, false)),
        }
    }

    #[cfg(feature = "client")]
    async fn connect(self, dst: Uri) -> Result<Conn, ConnectError> {
        // Prepare TLS before opening the socket that carries it, so a slow
        // first load of the system roots cannot outlast the server's
        // handshake deadline on an already open connection.
        let tls = match is_https(&dst) {
            true => Some(self.tls.get().await?),
            false => None,
        };
        let intercept = self
            .proxies
            .as_ref()
            .and_then(|proxies| proxies.intercept(&dst));
        let Some(intercept) = intercept else {
            let stream = self.socket(&dst).await?;
            return match tls {
                Some(connector) => {
                    let (stream, h2) = Self::tls_stream(connector, stream, &dst).await?;
                    Ok(Conn::new(stream, h2, false))
                }
                None => Ok(Conn::new(stream, false, false)),
            };
        };
        let direct = Self {
            proxies: None,
            ..self.clone()
        };
        let Some(connector) = tls else {
            // A plain request goes to the proxy whole, in absolute form.
            let proxy = Box::pin(direct.connect(intercept.uri().clone())).await?;
            return Ok(Conn::new(proxy.into_stream(), false, true));
        };
        let mut tunnel = Tunnel::new(intercept.uri().clone(), direct);
        if let Some(auth) = intercept.basic_auth() {
            tunnel = tunnel.with_auth(auth.clone());
        }
        poll_fn(|cx| tunnel.poll_ready(cx))
            .await
            .map_err(|source| ConnectError::Proxy {
                source: Box::new(source),
            })?;
        let tunneled = tunnel
            .call(dst.clone())
            .await
            .map_err(|source| ConnectError::Proxy {
                source: Box::new(source),
            })?;
        let (stream, h2) = Self::tls_stream(connector, tunneled.into_stream(), &dst).await?;
        Ok(Conn::new(stream, h2, false))
    }

    /// A nuclei socket to `dst`'s host, on the first address it resolves to
    /// that takes the connection.
    async fn socket(&self, dst: &Uri) -> io::Result<Stream> {
        let host = host(dst)?;
        let port = dst
            .port_u16()
            .unwrap_or(if is_https(dst) { 443 } else { 80 });
        let connecting = async {
            let addresses: Vec<SocketAddr> = match host.parse::<IpAddr>() {
                Ok(ip) => vec![SocketAddr::new(ip, port)],
                Err(_) => self.resolve_host(host, port).await?,
            };
            if addresses.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{host} has no address"),
                ));
            }
            let socket = first_connected(addresses).await?;
            socket.get_ref().set_nodelay(true)?;
            self.tcp_keepalive.apply(socket.get_ref())?;
            Ok(Stream::Plain(socket))
        };
        match self.connect_timeout {
            Some(limit) => nuclei::time::timeout(limit, connecting)
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))?,
            None => connecting.await,
        }
    }

    async fn resolve_host(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        #[cfg(feature = "client")]
        if let Some(resolver) = &self.resolver {
            return resolver.resolve(host.to_owned(), port).await;
        }
        Ok(nuclei::net::lookup_host((host.to_owned(), port))
            .await?
            .collect())
    }

    async fn tls_stream(
        connector: TlsConnector,
        stream: Stream,
        dst: &Uri,
    ) -> Result<(Stream, bool), ConnectError> {
        let name = ServerName::try_from(host(dst)?.to_owned())?;
        let tls = connector.connect(name, stream).await?;
        let h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2");
        Ok((Stream::Tls(Box::new(tls)), h2))
    }
}

/// A socket to the first of `addresses` to take the connection, as hyper's
/// connector makes one: the addresses of the first one's family in order,
/// joined by the other family's in order once [`FALLBACK_DELAY`] passes or
/// the first family fails. When both fail, the error of the one that failed
/// last.
async fn first_connected(addresses: Vec<SocketAddr>) -> io::Result<TcpStream> {
    let ipv6 = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let (preferred, fallback): (Vec<SocketAddr>, Vec<SocketAddr>) = addresses
        .into_iter()
        .partition(|address| address.is_ipv6() == ipv6);
    let mut preferred = pin!(TcpStream::connect(&preferred[..]));
    if fallback.is_empty() {
        return preferred.await;
    }
    let mut fallback = pin!(TcpStream::connect(&fallback[..]));
    match nuclei::time::timeout(FALLBACK_DELAY, preferred.as_mut()).await {
        Ok(Ok(socket)) => return Ok(socket),
        Ok(Err(_)) => return fallback.await,
        Err(_) => {}
    }
    nuclei::select! {
        biased;
        connected = preferred.as_mut() => match connected {
            Ok(socket) => Ok(socket),
            Err(_) => fallback.await,
        },
        connected = fallback.as_mut() => match connected {
            Ok(socket) => Ok(socket),
            Err(_) => preferred.await,
        },
    }
}

fn is_https(uri: &Uri) -> bool {
    matches!(uri.scheme_str(), Some("https" | "wss"))
}

/// The host of `uri`, without an IPv6 literal's brackets.
fn host(uri: &Uri) -> io::Result<&str> {
    uri.host()
        .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the URL has no host"))
}

#[cfg(test)]
mod tests {
    use super::TcpKeepaliveConfig;
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    #[test]
    fn tcp_keepalive_config_applies_only_when_configured() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let default_stream = TcpStream::connect(addr).unwrap();
        let _server_default = listener.accept().unwrap();
        TcpKeepaliveConfig::default()
            .apply(&default_stream)
            .unwrap();
        assert!(!socket2::SockRef::from(&default_stream).keepalive().unwrap());

        let configured_stream = TcpStream::connect(addr).unwrap();
        let _server_configured = listener.accept().unwrap();
        let config = TcpKeepaliveConfig {
            idle: Some(Duration::from_secs(15)),
            interval: Some(Duration::from_secs(5)),
            retries: Some(3),
        };
        config.apply(&configured_stream).unwrap();
        let sock = socket2::SockRef::from(&configured_stream);
        assert!(sock.keepalive().unwrap());
        assert_eq!(sock.tcp_keepalive_time().unwrap(), Duration::from_secs(15));
        assert_eq!(
            sock.tcp_keepalive_interval().unwrap(),
            Duration::from_secs(5)
        );
        assert_eq!(sock.tcp_keepalive_retries().unwrap(), 3);
    }
}

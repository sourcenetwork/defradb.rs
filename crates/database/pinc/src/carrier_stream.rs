//! A hub carrier's bytes, and the RFC 6455 handshake both ends of one speak.
//!
//! pinc frames and deframes a WebSocket carrier itself (`CarrierKind::Ws`),
//! and TLS is the host's work (`pinc::relay` says so). So the host's whole
//! job is the stream underneath: a nuclei socket, TLS over one as a server
//! (the hub's `--ws` listener answering `wss://`) or as a client (the node
//! dialling one), and the opening handshake that turns either into a
//! WebSocket.
//!
//! [`CarrierStream`] also holds the bytes the handshake read past its own
//! head. A WebSocket client may send a frame before the server's `101`
//! reaches it, and a relay may send one before a peer's request head does;
//! those bytes belong to the carrier, so they are kept and handed out first.

use std::cell::RefCell;
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use base64::Engine as _;
use futures::io::{AsyncRead, AsyncWrite};
use sha1::{Digest as _, Sha1};

use net::tls::ClientTlsStream;
#[cfg(any(test, feature = "hub"))]
use net::tls::ServerTlsStream;

/// The RFC 6455 GUID a client's key is hashed with.
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// How long one handshake may take: a request head, or the answer to one.
pub(super) const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The most bytes of a handshake head read before the stream is refused: a
/// head is a few hundred bytes, and pinc's own framing starts right after.
const MAX_HEAD: usize = 8 * 1024;

/// The first bytes of a WebSocket upgrade: an HTTP request line's start.
#[cfg(any(test, feature = "hub"))]
pub(super) const WS_OPENING: [u8; 4] = *b"GET ";

/// A carrier's bytes, plain or over TLS, and the bytes its handshake read
/// that pinc must see first.
///
/// pinc keeps one read and one write in flight per stream and polls both on
/// its own task, so [`read`](Self::read) and [`write`](Self::write) take
/// `&self`. The socket is a `RefCell` borrowed **inside one poll** and never
/// across a `Pending`: the polling future holds nothing while it waits, so
/// the two directions never contend and no lock is needed.
pub(super) struct CarrierStream {
    state: RefCell<StreamState>,
}

struct StreamState {
    io: StreamIo,
    /// Bytes read for the handshake that belong to the carrier.
    #[cfg(any(test, feature = "hub"))]
    prefix: Vec<u8>,
}

enum StreamIo {
    Plain(nuclei::net::TcpStream),
    #[cfg(any(test, feature = "hub"))]
    Server(Box<ServerTlsStream<nuclei::net::TcpStream>>),
    Client(Box<ClientTlsStream<nuclei::net::TcpStream>>),
}

impl CarrierStream {
    pub(super) fn plain(socket: nuclei::net::TcpStream) -> Self {
        Self::with_io(StreamIo::Plain(socket))
    }

    #[cfg(any(test, feature = "hub"))]
    pub(super) fn server_tls(stream: ServerTlsStream<nuclei::net::TcpStream>) -> Self {
        Self::with_io(StreamIo::Server(Box::new(stream)))
    }

    pub(super) fn client_tls(stream: ClientTlsStream<nuclei::net::TcpStream>) -> Self {
        Self::with_io(StreamIo::Client(Box::new(stream)))
    }

    fn with_io(io: StreamIo) -> Self {
        Self {
            state: RefCell::new(StreamState {
                io,
                #[cfg(any(test, feature = "hub"))]
                prefix: Vec::new(),
            }),
        }
    }

    /// Hand pinc `bytes` before whatever the socket has: the handshake read
    /// them while it looked for its own head.
    #[cfg(any(test, feature = "hub"))]
    pub(super) fn push_back(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        // Called before pinc sees the stream, so nothing polls it yet.
        let mut state = self.state.borrow_mut();
        let mut prefix = bytes.to_vec();
        prefix.extend_from_slice(&state.prefix);
        state.prefix = prefix;
    }

    pub(super) async fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(any(test, feature = "hub"))]
        {
            // The handshake's held-back bytes first, which costs no poll.
            let held = {
                let mut state = self.state.borrow_mut();
                match state.prefix.is_empty() {
                    true => None,
                    false => {
                        let take = state.prefix.len().min(buf.len());
                        let (head, rest) = state.prefix.split_at(take);
                        buf.get_mut(..take)
                            .unwrap_or_default()
                            .copy_from_slice(head);
                        state.prefix = rest.to_vec();
                        Some(take)
                    }
                }
            };
            if let Some(take) = held {
                return Ok(take);
            }
        }
        // The socket is borrowed for the poll alone: a `Pending` leaves it
        // free for the write in flight.
        poll_fn(|cx| self.state.borrow_mut().io.poll_read(cx, buf)).await
    }

    /// Write `buf`, then flush: `futures-rustls` may report a write complete
    /// while ciphertext still sits in its own buffer, and pinc counts on a
    /// completion meaning the bytes left this host.
    pub(super) async fn write(&self, buf: &[u8]) -> io::Result<usize> {
        let wrote = poll_fn(|cx| self.state.borrow_mut().io.poll_write(cx, buf)).await?;
        if wrote > 0 {
            poll_fn(|cx| self.state.borrow_mut().io.poll_flush(cx)).await?;
        }
        Ok(wrote)
    }

    pub(super) async fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let wrote = self.write(buf).await?;
            if wrote == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            buf = buf.get(wrote..).unwrap_or_default();
        }
        Ok(())
    }

    /// End the stream: the bytes written behind reach the kernel, then the
    /// connection closes.
    pub(super) async fn shutdown(&self) {
        // A peer that stopped reading can keep TLS's close-notify pending
        // forever; the slot must still be freed, so the graceful close gets a
        // deadline before the socket is shut regardless.
        let _ = nuclei::time::timeout(
            HANDSHAKE_TIMEOUT,
            poll_fn(|cx| self.state.borrow_mut().io.poll_close(cx)),
        )
        .await;
        let mut state = self.state.borrow_mut();
        let io = &mut state.io;
        match io {
            StreamIo::Plain(socket) => {
                let _ = socket.get_ref().shutdown(std::net::Shutdown::Both);
            }
            #[cfg(any(test, feature = "hub"))]
            StreamIo::Server(stream) => {
                let _ = stream
                    .get_ref()
                    .0
                    .get_ref()
                    .shutdown(std::net::Shutdown::Both);
            }
            StreamIo::Client(stream) => {
                let _ = stream
                    .get_ref()
                    .0
                    .get_ref()
                    .shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

impl StreamIo {
    fn poll_read(&mut self, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
        match self {
            Self::Plain(socket) => Pin::new(socket).poll_read(cx, buf),
            #[cfg(any(test, feature = "hub"))]
            Self::Server(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
            Self::Client(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self {
            Self::Plain(socket) => Pin::new(socket).poll_flush(cx),
            #[cfg(any(test, feature = "hub"))]
            Self::Server(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
            Self::Client(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_write(&mut self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self {
            Self::Plain(socket) => Pin::new(socket).poll_write(cx, buf),
            #[cfg(any(test, feature = "hub"))]
            Self::Server(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
            Self::Client(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self {
            Self::Plain(socket) => Pin::new(socket).poll_close(cx),
            #[cfg(any(test, feature = "hub"))]
            Self::Server(stream) => Pin::new(stream.as_mut()).poll_close(cx),
            Self::Client(stream) => Pin::new(stream.as_mut()).poll_close(cx),
        }
    }
}

/// Log a socket that would not stop coalescing packets: a carrier costs a
/// round trip per frame otherwise, which is pinc's own advice.
pub(super) fn set_nodelay(socket: &nuclei::net::TcpStream) {
    if let Err(error) = socket.get_ref().set_nodelay(true) {
        tracing::debug!(%error, "could not disable Nagle's algorithm on a carrier");
    }
}

/// `Sec-WebSocket-Accept`: the SHA-1 of the client's key and the GUID, in
/// base64 (RFC 6455 § 1.3).
fn websocket_accept(key: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(key.as_bytes());
    hasher.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
}

/// A client's key: 16 random bytes in base64 (RFC 6455 § 4.1).
fn websocket_key() -> io::Result<String> {
    let fresh = crypto::generate_aes256().map_err(|error| io::Error::other(error.to_string()))?;
    let sixteen = fresh.get(..16).unwrap_or_default();
    Ok(base64::engine::general_purpose::STANDARD.encode(sixteen))
}

/// The `Sec-WebSocket-Key` a head carries. A head with none, or one that is
/// not a WebSocket request, has no answer.
#[cfg(any(test, feature = "hub"))]
fn request_key(head: &[u8]) -> io::Result<String> {
    let text = String::from_utf8_lossy(head);
    text.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("sec-websocket-key")
                .then(|| value.trim().to_owned())
        })
        .filter(|_| text.starts_with("GET "))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no Sec-WebSocket-Key"))
}

/// Read a head up to its blank line, keeping every byte past it.
async fn read_head(stream: &CarrierStream, first: &[u8]) -> io::Result<Vec<u8>> {
    let mut head = first.to_vec();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the WebSocket head is too long",
            ));
        }
        if stream.read(&mut byte).await? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the stream closed inside its WebSocket head",
            ));
        }
        head.push(byte[0]);
    }
    Ok(head)
}

/// Answer the WebSocket upgrade `stream` opened with, once its request head
/// has arrived, with RFC 6455's `101`. `first` is the request's own opening
/// bytes, which the caller read to tell this from another protocol.
#[cfg(any(test, feature = "hub"))]
pub(super) async fn answer_upgrade(stream: &CarrierStream, first: &[u8]) -> io::Result<()> {
    let head = read_head(stream, first).await?;
    let accept = websocket_accept(&request_key(&head)?);
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(response.as_bytes()).await
}

/// Upgrade `stream` to a WebSocket as its client: write the request, then
/// check the answer before pinc frames a byte on it.
pub(super) async fn client_upgrade(stream: &CarrierStream, host: &str) -> io::Result<()> {
    let key = websocket_key()?;
    let request = format!(
        "GET / HTTP/1.1\r\n\
         Host: {host}\r\n\
         Connection: Upgrade\r\n\
         Upgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: {key}\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await?;
    let head = read_head(stream, &[]).await?;
    let text = String::from_utf8_lossy(&head);
    let switched = text.starts_with("HTTP/1.1 101 ") || text.starts_with("HTTP/1.0 101 ");
    let accept = text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("sec-websocket-accept")
            .then(|| value.trim().to_owned())
    });
    match (switched, accept) {
        (true, Some(accept)) if accept == websocket_accept(&key) => Ok(()),
        (true, Some(_)) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the hub's Sec-WebSocket-Accept is not the key's",
        )),
        (true, None) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the hub's answer has no Sec-WebSocket-Accept",
        )),
        (false, _) => Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!(
                "the hub refused the WebSocket upgrade: {}",
                text.lines().next().unwrap_or_default()
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accept_header_is_rfc_6455s() {
        // RFC 6455 § 1.3's own example.
        assert_eq!(
            websocket_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn a_key_is_sixteen_bytes_in_base64() {
        let key = websocket_key().expect("a key");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&key)
            .expect("base64");
        assert_eq!(bytes.len(), 16);
    }

    #[test]
    fn a_head_without_a_key_is_not_a_websocket_request() {
        assert!(request_key(b"GET / HTTP/1.1\r\n\r\n").is_err());
        assert!(request_key(b"POST / HTTP/1.1\r\nSec-WebSocket-Key: k\r\n\r\n").is_err());
        assert_eq!(
            request_key(b"GET / HTTP/1.1\r\nsec-websocket-key: k \r\n\r\n").unwrap(),
            "k"
        );
    }
}

//! One client connection on a nuclei socket: the frontend messages read
//! from it, the backend messages written to it, and the client's state
//! pgwire's handlers read and change.

use std::collections::HashMap;
use std::fmt::Write;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{ready, Context, Poll};

use bytes::{Buf, BytesMut};
use futures::io::{AsyncRead, AsyncWrite};
use futures::Sink;
use net::tls::ServerTlsStream;
use nuclei::net::TcpStream;
use pgwire::api::portal::{Portal, PortalExecutionState};
use pgwire::api::store::PortalStore;
use pgwire::api::{
    ClientInfo, ClientPortalStore, DefaultClient, PgWireConnectionState, DEFAULT_NAME,
};
use pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use pgwire::messages::extendedquery::Execute;
use pgwire::messages::response::TransactionStatus;
use pgwire::messages::startup::SecretKey;
use pgwire::messages::{
    DecodeContext, PgWireBackendMessage, PgWireFrontendMessage, ProtocolVersion,
};
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use rustls::pki_types::CertificateDer;

/// Includes the tag, if any, and the length word.
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// The signed length includes itself but not the tag. Never count bytes of
/// a pipelined message toward the current message's mandatory fields.
fn check_frame_length(buf: &[u8], startup: bool) -> PgWireResult<()> {
    let offset = usize::from(!startup);
    if buf.len() < offset + 4 {
        return Ok(());
    }
    let declared = (&buf[offset..]).get_i32();
    let limit = MAX_FRAME_BYTES - offset;
    if declared > limit as i32 {
        return Err(PgWireError::MessageTooLarge(limit, declared as usize));
    }
    let fields = if startup {
        4 // Protocol version or negotiation code.
    } else {
        match buf[0] {
            b'P' => 4, // Two strings and a parameter count.
            b'B' => 8, // Two strings and three counts.
            b'C' | b'D' => 2,
            b'E' => 5,
            b'Q' | b'f' => 1,
            _ => 0, // Empty bodies are legal; pgwire checks the tag.
        }
    };
    if declared < 4 + fields {
        return Err(PgWireError::UserError(Box::new(ErrorInfo::new(
            "FATAL".into(),
            "08P01".into(),
            "invalid frontend message length".into(),
        ))));
    }
    Ok(())
}

/// How much a read asks the socket for at once.
const READ_CHUNK: usize = 16 * 1024;

/// Pending output past which a send waits for the socket to take some.
const WRITE_HIGH_WATER: usize = 64 * 1024;

// Bound both the number of saved counters and the bytes retained by their keys.
const MAX_SUSPENDED: usize = 128;
const MAX_PORTAL_NAME_BYTES: usize = 1024;

/// pgwire counts only the rows in the current Execute, even when it
/// completes a suspended mutation with RETURNING.
struct Page {
    rows: usize,
    resumed: bool,
    suspended: bool,
}

pub(crate) struct Connection<S> {
    socket: ConnectionStream,
    read: BytesMut,
    chunk: Box<[u8]>,
    write: BytesMut,
    client: DefaultClient<S>,
    decode: DecodeContext,
    // Statement name to live named portals, owned by this connection alone.
    dependents: RapidHashMap<String, RapidHashSet<String>>,
    suspended_rows: RapidHashMap<String, usize>,
    paging_refusals: u64,
    page: Option<Page>,
    closed: bool,
}

enum ConnectionStream {
    Plain(TcpStream),
    Tls(Box<ServerTlsStream<TcpStream>>),
}

impl AsyncRead for ConnectionStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            ConnectionStream::Plain(socket) => Pin::new(socket).poll_read(cx, buf),
            ConnectionStream::Tls(socket) => Pin::new(socket.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ConnectionStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            ConnectionStream::Plain(socket) => Pin::new(socket).poll_write(cx, buf),
            ConnectionStream::Tls(socket) => Pin::new(socket.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ConnectionStream::Plain(socket) => Pin::new(socket).poll_flush(cx),
            ConnectionStream::Tls(socket) => Pin::new(socket.as_mut()).poll_flush(cx),
        }
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ConnectionStream::Plain(socket) => Pin::new(socket).poll_close(cx),
            ConnectionStream::Tls(socket) => Pin::new(socket.as_mut()).poll_close(cx),
        }
    }
}

impl<S> Connection<S> {
    pub(crate) fn new(socket: TcpStream, peer: SocketAddr) -> Self {
        Self::with_stream(ConnectionStream::Plain(socket), peer, false)
    }

    pub(crate) fn tls(socket: ServerTlsStream<TcpStream>, peer: SocketAddr) -> Self {
        Self::with_stream(ConnectionStream::Tls(Box::new(socket)), peer, true)
    }

    fn with_stream(socket: ConnectionStream, peer: SocketAddr, secure: bool) -> Self {
        Self {
            socket,
            read: BytesMut::with_capacity(READ_CHUNK),
            chunk: vec![0; READ_CHUNK].into_boxed_slice(),
            write: BytesMut::with_capacity(READ_CHUNK),
            client: DefaultClient::new(peer, secure),
            decode: DecodeContext::default(),
            dependents: RapidHashMap::new(),
            suspended_rows: RapidHashMap::new(),
            paging_refusals: 0,
            page: None,
            closed: false,
        }
    }

    /// The plaintext socket, for a TLS upgrade. Bytes the client sent after
    /// its SSLRequest and before the handshake would be lost, so they fail
    /// the upgrade, as PostgreSQL refuses them.
    pub(crate) fn into_plain(self) -> io::Result<TcpStream> {
        if !self.read.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "received unencrypted data after SSLRequest",
            ));
        }
        match self.socket {
            ConnectionStream::Plain(socket) => Ok(socket),
            ConnectionStream::Tls(_) => Err(io::Error::other("TLS is already active")),
        }
    }

    pub(super) fn clear_bindings(&mut self) {
        self.dependents.clear();
        self.suspended_rows.clear();
    }

    pub(super) fn forget_binding(&mut self, portal: &Portal<S>) {
        self.suspended_rows.remove(&portal.name);
        let owner = &portal.statement.id;
        if let Some(names) = self.dependents.get_mut(owner) {
            names.remove(&portal.name);
            if names.is_empty() {
                self.dependents.remove(owner);
            }
        }
    }

    pub(super) fn remember_binding(&mut self, name: String, previous: Option<&Portal<S>>)
    where
        S: Clone + Send + Sync,
    {
        if let Some(previous) = previous {
            self.forget_binding(previous);
        }
        let Some(portal) = self.portal_store().get_portal(&name) else {
            return;
        };
        let owner = &portal.statement.id;
        if let Some(names) = self.dependents.get_mut(owner) {
            names.insert(name);
        } else {
            self.dependents
                .insert(owner.clone(), RapidHashSet::from_iter([name]));
        }
    }

    /// pgwire's store can look up a portal, but cannot enumerate a statement's
    /// dependents. The name narrows the search; only the original Arc proves
    /// ownership. Replacing an unnamed statement can leave older portals live.
    pub(super) fn close_statement_portals(&mut self, name: &str)
    where
        S: Clone + Send + Sync,
    {
        let store = self.client.portal_store();
        let Some(statement) = store.get_statement(name) else {
            return;
        };
        let named = self.dependents.remove(name);
        // pgwire may discard the unnamed slot on Execute. Read it directly
        // rather than keeping a second copy of its changing owner.
        for key in named
            .iter()
            .flatten()
            .map(String::as_str)
            .chain([DEFAULT_NAME])
        {
            if store
                .get_portal(key)
                .is_some_and(|p| Arc::ptr_eq(&p.statement, &statement))
            {
                store.rm_portal(key);
                self.suspended_rows.remove(key);
            }
        }
    }

    /// Only named portals survive Execute. Reuse the saved key on resume;
    /// an ordinary unlimited execution needs neither a name copy nor a counter.
    pub(super) fn begin_execute(&mut self, execute: &Execute) -> PgWireResult<Option<String>>
    where
        S: Clone + Send + Sync,
    {
        let Some(name) = execute.name.as_deref().filter(|&name| name != DEFAULT_NAME) else {
            return Ok(None);
        };
        let (name, rows) = match self.suspended_rows.remove_entry(name) {
            // pgwire resumes the stream directly, bypassing execute_sql's
            // transaction check. Fresh executions may still end the block.
            Some(_) if self.transaction_status() == TransactionStatus::Error => {
                return Err(crate::DefraQueryHandler::aborted_transaction());
            }
            Some(entry) => entry,
            None if execute.max_rows <= 0 => return Ok(None),
            // Refuse before a mutation could commit. Evicting an existing
            // counter would silently corrupt that portal's final command tag.
            None if self.suspended_rows.len() >= MAX_SUSPENDED
                || name.len() > MAX_PORTAL_NAME_BYTES =>
            {
                // Only an initial Execute can need a new slot. Let pgwire
                // answer a missing portal or send NoData for a finished one.
                let Some(portal) = self.portal_store().get_portal(name) else {
                    return Ok(None);
                };
                if portal
                    .state
                    .try_lock()
                    .is_ok_and(|state| matches!(*state, PortalExecutionState::Finished))
                {
                    return Ok(None);
                }
                self.paging_refusals = self.paging_refusals.saturating_add(1);
                tracing::warn!(
                    refusals = self.paging_refusals,
                    suspended = self.suspended_rows.len(),
                    name_bytes = name.len(),
                    "portal paging limit exceeded"
                );
                return Err(PgWireError::UserError(Box::new(ErrorInfo::new(
                    "ERROR".into(),
                    "54000".into(),
                    "portal paging limit exceeded".into(),
                ))));
            }
            None => (name.to_owned(), 0),
        };
        self.page = Some(Page {
            rows,
            resumed: rows != 0,
            suspended: false,
        });
        Ok(Some(name))
    }

    pub(super) fn end_execute(&mut self, name: Option<String>, success: bool) {
        if let (Some(name), Some(page)) = (name, self.page.take()) {
            if success && page.suspended {
                self.suspended_rows.insert(name, page.rows);
            }
        }
    }

    /// Whether this side closed the connection: nothing more is read from it.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    /// The next frontend message, or `None` once the client closed the
    /// connection. How a message is decoded depends on the state: an SSL
    /// request and the startup message have no type byte.
    pub(crate) async fn next(&mut self) -> Option<PgWireResult<PgWireFrontendMessage>> {
        loop {
            self.decode.protocol_version = self.client.protocol_version;
            let state = self.client.state;
            self.decode.awaiting_frontend_ssl =
                matches!(state, PgWireConnectionState::AwaitingSslRequest);
            self.decode.awaiting_frontend_startup = matches!(
                state,
                PgWireConnectionState::AwaitingSslRequest | PgWireConnectionState::AwaitingStartup
            );
            if let Err(error) =
                check_frame_length(&self.read, self.decode.awaiting_frontend_startup)
            {
                return Some(Err(error));
            }
            match PgWireFrontendMessage::decode(&mut self.read, &self.decode) {
                Ok(Some(message)) => return Some(Ok(message)),
                Ok(None) => {}
                Err(error) => return Some(Err(error)),
            }
            // Decode first so an exact fit never consumes the next frame's space.
            let room = MAX_FRAME_BYTES - self.read.len();
            let chunk = &mut self.chunk[..room.min(READ_CHUNK)];
            match futures::AsyncReadExt::read(&mut self.socket, chunk).await {
                Ok(0) => return None,
                Ok(read) => self.read.extend_from_slice(&self.chunk[..read]),
                Err(error) => return Some(Err(error.into())),
            }
        }
    }

    fn poll_write_out(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while !self.write.is_empty() {
            let written = ready!(Pin::new(&mut self.socket).poll_write(cx, &self.write))?;
            if written == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.write.advance(written);
        }
        Poll::Ready(Ok(()))
    }
}

impl<S> Sink<PgWireBackendMessage> for Connection<S> {
    type Error = io::Error;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.write.len() >= WRITE_HIGH_WATER {
            ready!(this.poll_write_out(cx))?;
        }
        Poll::Ready(Ok(()))
    }

    fn start_send(self: Pin<&mut Self>, mut message: PgWireBackendMessage) -> io::Result<()> {
        let this = self.get_mut();
        if let Some(page) = &mut this.page {
            match &mut message {
                PgWireBackendMessage::DataRow(_) => page.rows += 1,
                PgWireBackendMessage::PortalSuspended(_) => page.suspended = true,
                PgWireBackendMessage::CommandComplete(command) if page.resumed => {
                    if let Some(prefix) = ["INSERT 0 ", "UPDATE ", "DELETE "]
                        .into_iter()
                        .find(|prefix| command.tag.starts_with(prefix))
                    {
                        command.tag.truncate(prefix.len());
                        write!(command.tag, "{}", page.rows).expect("writing to a String");
                    }
                }
                _ => {}
            }
        }
        message.encode(&mut this.write).map_err(io::Error::other)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_write_out(cx))?;
        Pin::new(&mut this.socket).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.closed = true;
        ready!(this.poll_write_out(cx))?;
        Pin::new(&mut this.socket).poll_close(cx)
    }
}

impl<S> ClientInfo for Connection<S> {
    fn socket_addr(&self) -> SocketAddr {
        self.client.socket_addr
    }

    fn is_secure(&self) -> bool {
        self.client.is_secure
    }

    fn protocol_version(&self) -> ProtocolVersion {
        self.client.protocol_version()
    }

    fn set_protocol_version(&mut self, version: ProtocolVersion) {
        self.client.set_protocol_version(version);
    }

    fn pid_and_secret_key(&self) -> (i32, SecretKey) {
        self.client.pid_and_secret_key()
    }

    fn set_pid_and_secret_key(&mut self, pid: i32, secret_key: SecretKey) {
        self.client.set_pid_and_secret_key(pid, secret_key);
    }

    fn state(&self) -> PgWireConnectionState {
        self.client.state
    }

    fn set_state(&mut self, new_state: PgWireConnectionState) {
        self.client.set_state(new_state);
    }

    fn transaction_status(&self) -> TransactionStatus {
        self.client.transaction_status()
    }

    fn set_transaction_status(&mut self, new_status: TransactionStatus) {
        self.client.set_transaction_status(new_status);
    }

    fn metadata(&self) -> &HashMap<String, String> {
        self.client.metadata()
    }

    fn metadata_mut(&mut self) -> &mut HashMap<String, String> {
        self.client.metadata_mut()
    }

    fn sni_server_name(&self) -> Option<&str> {
        None
    }

    fn client_certificates<'a>(&self) -> Option<&[CertificateDer<'a>]> {
        None
    }
}

impl<S> ClientPortalStore for Connection<S> {
    type PortalStore = <DefaultClient<S> as ClientPortalStore>::PortalStore;

    fn portal_store(&self) -> &Self::PortalStore {
        self.client.portal_store()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nuclei::io::AsyncWriteExt;
    use nuclei::net::{TcpListener, TcpStream};
    use nuclei::time::timeout;
    use pgwire::api::{ClientInfo, PgWireConnectionState};
    use pgwire::messages::PgWireFrontendMessage;

    use super::{check_frame_length, Connection, MAX_FRAME_BYTES, READ_CHUNK};

    /// A read asks the socket for no more than the budget has room for, so
    /// the bytes pipelined behind a frame that exactly fills it stay in the
    /// socket instead of growing the buffer past 16 MiB.
    #[test]
    #[mantra_macros::req_test("defra.pgwire.frame.budget")]
    fn a_read_never_buffers_past_the_frame_budget() {
        let edge = edge::testing::edge();
        edge.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.get_ref().local_addr().unwrap();
            let client = TcpStream::connect(address).await.unwrap();
            let (socket, peer) = listener.accept().await.unwrap();
            let mut connection = Connection::<()>::new(socket, peer);
            connection.set_state(PgWireConnectionState::ReadyForQuery);

            // The Sync offsets the reads from the frame's end, so one read
            // would straddle the Query and the Syncs behind it.
            let sync = [b'S', 0, 0, 0, 4];
            let mut bytes = sync.to_vec();
            bytes.push(b'Q');
            bytes.extend_from_slice(&(MAX_FRAME_BYTES as u32 - 1).to_be_bytes());
            bytes.resize(sync.len() + MAX_FRAME_BYTES, b'a');
            *bytes.last_mut().unwrap() = 0;
            for _ in 0..READ_CHUNK {
                bytes.extend_from_slice(&sync);
            }
            let sender = edge
                .spawn(async move {
                    let mut client = client;
                    client.write_all(&bytes).await.unwrap();
                    client.flush().await.unwrap();
                    client
                })
                .within(Duration::MAX);

            let limit = Duration::from_secs(30);
            let next = timeout(limit, connection.next()).await.unwrap();
            assert!(matches!(next, Some(Ok(PgWireFrontendMessage::Sync(_)))));
            let next = timeout(limit, connection.next()).await.unwrap();
            assert!(matches!(next, Some(Ok(PgWireFrontendMessage::Query(_)))));
            assert!(
                connection.read.is_empty(),
                "{} bytes buffered behind a frame that fills the budget",
                connection.read.len()
            );
            for _ in 0..READ_CHUNK {
                let next = timeout(limit, connection.next()).await.unwrap();
                assert!(matches!(next, Some(Ok(PgWireFrontendMessage::Sync(_)))));
            }
            let _client = timeout(limit, sender).await.unwrap().unwrap();
        })
        .unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.pgwire.frame.budget")]
    fn the_frame_limit_includes_the_tag_only_after_startup() {
        for startup in [true, false] {
            let offset = usize::from(!startup);
            let max = (MAX_FRAME_BYTES - offset) as i32;
            let mut header = [b'Q'; 5];
            for declared in [max, max + 1] {
                header[1..].copy_from_slice(&declared.to_be_bytes());
                let buf = &header[1 - offset..];
                assert_eq!(check_frame_length(buf, startup).is_ok(), declared == max);
            }
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.pgwire.frame.length")]
    fn typed_lengths_include_their_own_header() {
        for (tag, minimum) in [
            (b'P', 8_i32),
            (b'B', 12),
            (b'C', 6),
            (b'D', 6),
            (b'E', 9),
            (b'Q', 5),
            (b'f', 5),
            (b'S', 4),
            (b'H', 4),
            (b'd', 4),
            (b'c', 4),
            (b'X', 4),
        ] {
            let mut bytes = [0; 32];
            bytes[0] = tag;
            for length in [i32::MIN, -1, minimum - 1, minimum, minimum + 1] {
                bytes[1..5].copy_from_slice(&length.to_be_bytes());
                assert!(check_frame_length(&bytes[..4], false).is_ok());
                assert_eq!(
                    check_frame_length(&bytes, false).is_ok(),
                    length >= minimum,
                    "tag {tag}, length {length}"
                );
            }
        }
    }
}

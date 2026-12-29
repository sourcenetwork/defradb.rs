//! The Postgres wire loop on a nuclei socket, driven with raw protocol
//! bytes against pgwire's no-op handlers: an empty query answers without
//! a handler, any other query fails with a fatal error. A connection whose
//! edge stops accepting finishes the message in progress, an idle one
//! closes at once.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use edge::{Edge, Scope, Task};
use futures::Sink;
use net::tls::{ClientConfig, ServerConfig, TlsAcceptor, TlsConnector};
use nuclei::io::{AsyncReadExt, AsyncWriteExt};
use nuclei::net::{TcpListener, TcpStream};
use nuclei::time::{timeout, Instant};
use pgwire::api::query::SimpleQueryHandler;
use pgwire::api::results::{Response, Tag};
use pgwire::api::{ClientInfo, ClientPortalStore, ErrorHandler, PgWireServerHandlers};
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::PgWireBackendMessage;
use query::{
    QueryExecutor, QueryRequest, QueryResponse, StaticCollectionProvider, TransactionHandle,
};
use regolith::sync::{Event, SegQueue};
use rustls::pki_types::{PrivateKeyDer, ServerName};
use rustls::RootCertStore;

const LIMIT: Duration = Duration::from_secs(10);

struct Defaults;

impl PgWireServerHandlers for Defaults {}

/// Handlers whose query waits until `release`, saying on `started` that it
/// began, then completes.
#[derive(Clone)]
struct Gated {
    started: Arc<Event>,
    release: Arc<Event>,
}

impl Gated {
    fn new() -> Self {
        Self {
            started: Arc::new(Event::new()),
            release: Arc::new(Event::new()),
        }
    }
}

#[async_trait]
impl SimpleQueryHandler for Gated {
    async fn do_query<C>(&self, _client: &mut C, _query: &str) -> PgWireResult<Vec<Response>>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: std::fmt::Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        self.started.set();
        self.release.wait().await;
        Ok(vec![Response::Execution(Tag::new("SELECT"))])
    }
}

impl PgWireServerHandlers for Gated {
    fn simple_query_handler(&self) -> Arc<impl SimpleQueryHandler> {
        Arc::new(self.clone())
    }
}

/// Records whether the query handler saw the session as secure.
#[derive(Clone)]
struct SecureProbe(Arc<AtomicBool>);

#[async_trait]
impl SimpleQueryHandler for SecureProbe {
    async fn do_query<C>(&self, client: &mut C, _query: &str) -> PgWireResult<Vec<Response>>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: std::fmt::Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        self.0.store(client.is_secure(), Ordering::SeqCst);
        Ok(vec![Response::Execution(Tag::new("SELECT"))])
    }
}

impl PgWireServerHandlers for SecureProbe {
    fn simple_query_handler(&self) -> Arc<impl SimpleQueryHandler> {
        Arc::new(self.clone())
    }
}

/// A client connected to a listener, and the server's task on `edge` for
/// that one connection.
async fn connection<H>(edge: &Edge, handlers: H) -> (TcpStream, Task<pg_compat::Result<()>>)
where
    H: PgWireServerHandlers + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.get_ref().local_addr().unwrap();
    let client = TcpStream::connect(address).await.unwrap();
    let (socket, peer) = listener.accept().await.unwrap();
    let server = edge
        .spawn(pg_compat::wire::serve(socket, peer, handlers, edge.clone()))
        .within(Duration::MAX);
    (client, server)
}

/// Completes the startup of `client`.
async fn start_up<S>(client: &mut S)
where
    S: nuclei::io::AsyncRead + nuclei::io::AsyncWrite + Unpin,
{
    start_up_with(client, &startup()).await;
}

async fn start_up_with<S>(client: &mut S, startup: &[u8])
where
    S: nuclei::io::AsyncRead + nuclei::io::AsyncWrite + Unpin,
{
    send(client, startup).await;
    until_ready(client).await;
}

fn message(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend_from_slice(&(body.len() as u32 + 4).to_be_bytes());
    bytes.extend_from_slice(body);
    bytes
}

fn startup() -> Vec<u8> {
    let mut body = 196_608u32.to_be_bytes().to_vec();
    body.extend_from_slice(b"user\0test\0database\0test\0\0");
    let mut bytes = (body.len() as u32 + 4).to_be_bytes().to_vec();
    bytes.extend_from_slice(&body);
    bytes
}

fn anonymous_startup_packet() -> Vec<u8> {
    let mut body = 196_608u32.to_be_bytes().to_vec();
    body.extend_from_slice(b"user\0anonymous\0database\0test\0\0");
    let mut bytes = (body.len() as u32 + 4).to_be_bytes().to_vec();
    bytes.extend_from_slice(&body);
    bytes
}

/// The next backend message, with its length checked before its body is read.
async fn receive<S>(client: &mut S) -> (u8, Vec<u8>)
where
    S: nuclei::io::AsyncRead + Unpin,
{
    let mut header = [0u8; 5];
    client.read_exact(&mut header).await.unwrap();
    let length = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    assert!(length <= 1 << 20, "a backend message of {length} bytes");
    let mut body = vec![0u8; length - 4];
    client.read_exact(&mut body).await.unwrap();
    (header[0], body)
}

/// The backend messages up to and including ReadyForQuery, bodies included.
async fn messages_until_ready<S>(client: &mut S) -> Vec<(u8, Vec<u8>)>
where
    S: nuclei::io::AsyncRead + Unpin,
{
    let mut messages = Vec::new();
    loop {
        let (kind, body) = receive(client).await;
        let ready = kind == b'Z';
        messages.push((kind, body));
        if ready {
            return messages;
        }
    }
}

/// The types of the backend messages up to and including ReadyForQuery,
/// and the body of the first.
async fn until_ready<S>(client: &mut S) -> (Vec<u8>, Vec<u8>)
where
    S: nuclei::io::AsyncRead + Unpin,
{
    let mut messages = messages_until_ready(client).await;
    let first = messages.first_mut().map(|(_, body)| std::mem::take(body));
    (
        messages.into_iter().map(|(kind, _)| kind).collect(),
        first.unwrap_or_default(),
    )
}

/// A null-terminated string as the protocol carries it.
fn cstring(value: &str) -> Vec<u8> {
    let mut bytes = value.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

/// A Parse: a statement name, its SQL, and the parameter types the client declared.
fn parse_message(name: &str, query: &str, type_oids: &[u32]) -> Vec<u8> {
    let mut body = cstring(name);
    body.extend(cstring(query));
    body.extend((type_oids.len() as u16).to_be_bytes());
    for oid in type_oids {
        body.extend(oid.to_be_bytes());
    }
    message(b'P', &body)
}

/// A Describe of a prepared statement.
fn describe_statement(name: &str) -> Vec<u8> {
    let mut body = vec![b'S'];
    body.extend(cstring(name));
    message(b'D', &body)
}

/// A Bind of a prepared statement to a portal with `parameters`.
fn bind_message(portal: &str, statement: &str, parameters: &[Option<&[u8]>]) -> Vec<u8> {
    let mut body = cstring(portal);
    body.extend(cstring(statement));
    body.extend(0u16.to_be_bytes());
    body.extend((parameters.len() as u16).to_be_bytes());
    for parameter in parameters {
        match parameter {
            None => body.extend((-1i32).to_be_bytes()),
            Some(data) => {
                body.extend((data.len() as i32).to_be_bytes());
                body.extend_from_slice(data);
            }
        }
    }
    body.extend(0u16.to_be_bytes());
    message(b'B', &body)
}

fn sync_message() -> Vec<u8> {
    message(b'S', &[])
}

/// The `C` (SQLSTATE) and `M` (message) fields of an ErrorResponse body.
fn error_fields(body: &[u8]) -> (String, String) {
    let (mut code, mut message) = (String::new(), String::new());
    let mut rest = body;
    while let Some(&field) = rest.first() {
        if field == 0 {
            break;
        }
        let end = rest[1..]
            .iter()
            .position(|&byte| byte == 0)
            .map_or(rest.len(), |offset| offset + 1);
        let value = String::from_utf8_lossy(&rest[1..end]).into_owned();
        match field {
            b'C' => code = value,
            b'M' => message = value,
            _ => {}
        }
        rest = &rest[end + 1..];
    }
    (code, message)
}

/// Each slot is described as TEXT, even when Parse declared another type.
fn assert_text_parameters(messages: &[(u8, Vec<u8>)], expected: u16) {
    let (_, body) = messages
        .iter()
        .find(|(kind, _)| *kind == b't')
        .expect("a ParameterDescription");
    assert_eq!(&body[..2], &expected.to_be_bytes());
    assert_eq!(body.len(), 2 + 4 * usize::from(expected));
    for oid in body[2..].as_chunks::<4>().0 {
        assert_eq!(u32::from_be_bytes(*oid), 25);
    }
}

/// A query executor the tests never reach: their statements stop at Parse,
/// Describe or Bind.
struct UnusedExecutor;

#[async_trait]
impl QueryExecutor for UnusedExecutor {
    async fn execute(&self, _request: QueryRequest) -> QueryResponse {
        unreachable!("the test statements never execute")
    }

    async fn execute_in_txn(
        &self,
        _request: QueryRequest,
        _handle: &TransactionHandle,
    ) -> QueryResponse {
        unreachable!("the test statements never execute")
    }

    async fn on_abort_in_txn(
        &self,
        _context: &defra_core::RequestContext,
        _handle: &TransactionHandle,
        _callback: storage::corekv::OnAbort,
    ) -> query::Result<()> {
        Ok(())
    }

    async fn on_commit_in_txn(
        &self,
        _context: &defra_core::RequestContext,
        _handle: &TransactionHandle,
        _callback: storage::corekv::OnCommit,
    ) -> query::Result<()> {
        Ok(())
    }

    async fn begin_txn(&self, _readonly: bool) -> query::Result<TransactionHandle> {
        unreachable!("the test statements never begin a transaction")
    }

    async fn commit_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        unreachable!("the test statements never commit")
    }

    async fn discard_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        unreachable!("the test statements never discard")
    }

    fn abandon_txn(&self, _handle: &TransactionHandle) {}

    async fn schema(&self) -> query::Result<String> {
        Ok(String::new())
    }
}

/// A real `PgServer` serving `executor` on a new scope of `edge`, with a
/// client past its anonymous startup.
async fn anonymous_session(
    edge: &Edge,
    executor: Arc<dyn QueryExecutor>,
) -> (TcpStream, Scope, Task<Result<(), String>>) {
    let scope = edge.scope();
    let (address, task) = real_server(edge, &scope, executor).await;
    let mut client = TcpStream::connect(address).await.unwrap();
    // The real server treats a non-anonymous username as a DID and requests a
    // JWT; use its anonymous startup path here.
    let mut startup_body = 196_608u32.to_be_bytes().to_vec();
    startup_body.extend_from_slice(b"user\0anonymous\0database\0test\0\0");
    let mut startup = (startup_body.len() as u32 + 4).to_be_bytes().to_vec();
    startup.extend_from_slice(&startup_body);
    send(&mut client, &startup).await;
    timeout(LIMIT, until_ready(&mut client))
        .await
        .expect("the server completes startup");
    (client, scope, task)
}

/// Stops `scope`, checks the client's connection closed with nothing more
/// from the server, and that the server finished without error.
async fn shut_down(scope: Scope, mut client: TcpStream, server: Task<Result<(), String>>) {
    scope.close();
    let mut rest = Vec::new();
    let _ = timeout(LIMIT, client.read_to_end(&mut rest)).await;
    assert!(rest.is_empty(), "the server sent {rest:?} while closing");
    assert!(scope.drain(LIMIT).await.is_complete());
    let served = timeout(LIMIT, server).await.expect("the server finishes");
    assert!(matches!(served, Ok(Ok(()))), "{served:?}");
}

async fn send<S>(client: &mut S, bytes: &[u8])
where
    S: nuclei::io::AsyncWrite + Unpin,
{
    client.write_all(bytes).await.unwrap();
    client.flush().await.unwrap();
}

fn tls_pair() -> (
    Arc<ServerConfig>,
    ClientConfig,
    rustls::pki_types::CertificateDer<'static>,
) {
    let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    let server = ServerConfig::builder_with_provider(net::tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key)
        .unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(certified.cert.der().clone()).unwrap();
    let client = ClientConfig::builder_with_provider(net::tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    (Arc::new(server), client, certified.cert.der().clone())
}

async fn connection_with_tls<H>(
    edge: &Edge,
    handlers: H,
    acceptor: Option<TlsAcceptor>,
    require_tls: bool,
) -> (TcpStream, Task<pg_compat::Result<()>>)
where
    H: PgWireServerHandlers + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.get_ref().local_addr().unwrap();
    let client = TcpStream::connect(address).await.unwrap();
    let (socket, peer) = listener.accept().await.unwrap();
    let server = edge
        .spawn(pg_compat::wire::serve_with_tls(
            socket,
            peer,
            handlers,
            edge.clone(),
            acceptor,
            require_tls,
        ))
        .within(Duration::MAX);
    (client, server)
}

#[test]
fn ssl_is_refused_then_queries_run_and_a_fatal_error_closes_the_connection() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (mut client, server) = connection(&edge, Defaults).await;

        send(&mut client, &[0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]).await;
        let mut refused = [0u8; 1];
        client.read_exact(&mut refused).await.unwrap();
        assert_eq!(&refused, b"N");

        send(&mut client, &startup()).await;
        let (kinds, authentication) = until_ready(&mut client).await;
        assert_eq!(kinds.first(), Some(&b'R'));
        assert_eq!(authentication, 0u32.to_be_bytes());

        send(&mut client, &message(b'Q', b";\0")).await;
        assert_eq!(until_ready(&mut client).await.0, b"IZ");

        send(&mut client, &message(b'Q', b"SELECT 1\0")).await;
        assert_eq!(until_ready(&mut client).await.0, b"EZ");

        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
        let served = timeout(Duration::from_secs(5), server).await;
        assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
    })
    .unwrap();
}

#[test]
fn a_client_that_starts_tls_directly_is_closed() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (mut client, server) = connection(&edge, Defaults).await;

        send(&mut client, &[0x16, 0x03, 0x01, 0x00, 0x05]).await;

        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
        let served = timeout(Duration::from_secs(5), server).await;
        assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
    })
    .unwrap();
}

#[test]
fn a_tls_session_reports_secure_and_serves_queries() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (acceptor, client_config, _certificate) = tls_pair();
        let secure = Arc::new(AtomicBool::new(false));
        let (mut client, server) = connection_with_tls(
            &edge,
            SecureProbe(Arc::clone(&secure)),
            Some(TlsAcceptor::from(acceptor)),
            false,
        )
        .await;

        send(&mut client, &[0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]).await;
        let mut accepted = [0u8; 1];
        client.read_exact(&mut accepted).await.unwrap();
        assert_eq!(accepted, *b"S");

        let mut client = TlsConnector::from(Arc::new(client_config))
            .connect(
                ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                client,
            )
            .await
            .unwrap();
        start_up(&mut client).await;
        send(&mut client, &message(b'Q', b"SELECT 1\0")).await;
        assert_eq!(until_ready(&mut client).await.0, b"CZ");
        assert!(
            secure.load(Ordering::SeqCst),
            "ClientInfo::is_secure is true"
        );

        drop(client);
        let served = timeout(Duration::from_secs(5), server).await;
        assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
    })
    .unwrap();
}

#[test]
fn a_direct_tls_session_serves_queries() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (acceptor, client_config, _certificate) = tls_pair();
        let secure = Arc::new(AtomicBool::new(false));
        let (client, server) = connection_with_tls(
            &edge,
            SecureProbe(Arc::clone(&secure)),
            Some(TlsAcceptor::from(acceptor)),
            false,
        )
        .await;

        let mut client = TlsConnector::from(Arc::new(client_config))
            .connect(
                ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                client,
            )
            .await
            .unwrap();
        start_up(&mut client).await;
        send(&mut client, &message(b'Q', b"SELECT 1\0")).await;
        assert_eq!(until_ready(&mut client).await.0, b"CZ");
        assert!(
            secure.load(Ordering::SeqCst),
            "ClientInfo::is_secure is true"
        );

        drop(client);
        let served = timeout(Duration::from_secs(5), server).await;
        assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
    })
    .unwrap();
}

/// A startup is not a typed message. Its first length byte is not a tag, so a
/// 16 MiB length meets the startup limit, not the typed-frame check, which
/// would read bytes 1..5 and report `invalid frontend message length`.
#[test]
#[mantra_macros::req_test("defra.pgwire.frame.length")]
fn a_startup_is_not_checked_as_a_typed_frame() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (mut client, server) = direct_tls_connection(&edge).await;

        send(&mut client, &[0x01, 0, 0, 0, 0, 3, 0, 0]).await;
        let (code, message) = refusal(&mut client).await;
        assert_eq!(code, "08P01");
        assert!(message.starts_with("Invalid message length"), "{message}");
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// A startup shorter than its length word and protocol version is refused
/// when the length word arrives. Without its minimum, pgwire keeps waiting for
/// eight bytes that never come, until the startup deadline.
#[test]
#[mantra_macros::req_test("defra.pgwire.frame.length")]
fn a_short_startup_is_refused_before_the_startup_deadline() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (mut client, server) = direct_tls_connection(&edge).await;

        send(&mut client, &7_u32.to_be_bytes()).await;
        assert_eq!(
            refusal(&mut client).await,
            (
                "08P01".to_string(),
                "invalid frontend message length".to_string()
            )
        );
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// A TLS session started directly, before any startup bytes.
async fn direct_tls_connection(
    edge: &Edge,
) -> (
    net::tls::ClientTlsStream<TcpStream>,
    Task<pg_compat::Result<()>>,
) {
    let (acceptor, client_config, _certificate) = tls_pair();
    let (client, server) =
        connection_with_tls(edge, Defaults, Some(TlsAcceptor::from(acceptor)), false).await;
    let client = TlsConnector::from(Arc::new(client_config))
        .connect(
            ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
            client,
        )
        .await
        .unwrap();
    (client, server)
}

/// The fatal error that ends the session, then the end of the stream. The
/// error must arrive within `LIMIT`, far short of the startup deadline.
async fn refusal<S>(client: &mut S) -> (String, String)
where
    S: nuclei::io::AsyncRead + Unpin,
{
    let (kind, body) = timeout(LIMIT, receive(client))
        .await
        .expect("the server answers at once");
    assert_eq!(kind, b'E');
    assert!(body.starts_with(b"SFATAL\0"), "{body:?}");
    let mut rest = Vec::new();
    // A TLS peer may end the stream without a close_notify, so only the bytes
    // and the deadline are checked, not the kind of end.
    let _ended = timeout(LIMIT, client.read_to_end(&mut rest))
        .await
        .expect("the server closes the connection after its error");
    assert!(rest.is_empty(), "{rest:?}");
    error_fields(&body)
}

/// Counts the errors pgwire's error handler is given.
struct CountedErrors(Arc<AtomicUsize>);

impl ErrorHandler for CountedErrors {
    fn on_error<C>(&self, _client: &C, _error: &mut PgWireError)
    where
        C: ClientInfo,
    {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct CountingErrors(Arc<AtomicUsize>);

impl PgWireServerHandlers for CountingErrors {
    fn error_handler(&self) -> Arc<impl ErrorHandler> {
        Arc::new(CountedErrors(Arc::clone(&self.0)))
    }
}

/// A malformed first packet, before any SSL or GSS request has been answered,
/// ends the session with the framing error and reaches the error handler.
#[test]
#[mantra_macros::req_test("defra.pgwire.frame.length")]
fn a_malformed_first_packet_is_refused_before_ssl_negotiation() {
    // A paused clock can advance to the deadline before the OS delivers TCP data.
    let edge = edge::testing::edge();
    edge.block_on(async {
        for (packet, message) in [
            // Shorter than the length word and a protocol version.
            (7_u32, "invalid frontend message length"),
            // One byte over the 16 MiB a startup may declare.
            (
                16 * 1024 * 1024 + 1,
                "Invalid message length, expected max 16777216, actual: 16777217",
            ),
        ] {
            let errors = Arc::new(AtomicUsize::new(0));
            let (mut client, server) = connection(&edge, CountingErrors(Arc::clone(&errors))).await;

            send(&mut client, &packet.to_be_bytes()).await;
            assert_eq!(
                refusal(&mut client).await,
                ("08P01".to_string(), message.to_string())
            );
            assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
            assert_eq!(errors.load(Ordering::SeqCst), 1, "{message}");
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.tls")]
fn the_real_pg_server_with_tls_serves_an_upgraded_and_a_direct_session() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let (server_config, client_config, _certificate) = tls_pair();
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = reservation.local_addr().unwrap();
        drop(reservation);
        let server = pg_compat::PgServer::new(
            address,
            Arc::new(GatedExecutor::released()),
            Arc::new(StaticCollectionProvider::new(vec![
                schema::CollectionVersion::new(
                    "Users",
                    "version",
                    "collection",
                    vec![schema::FieldDescription::new(
                        "name",
                        "name",
                        schema::FieldKind::Scalar(schema::ScalarKind::String),
                        schema::CType::LwwRegister,
                    )],
                ),
            ])),
            scope.edge().clone(),
        )
        .with_tls_config(server_config);
        let task = scope
            .edge()
            .spawn(async move { server.run().await.map_err(|error| error.to_string()) });
        timeout(LIMIT, async {
            while TcpStream::connect(address).await.is_err() {
                edge.sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the TLS server starts listening");

        let mut plain = TcpStream::connect(address).await.unwrap();
        send(&mut plain, &[0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]).await;
        let mut accepted = [0u8; 1];
        plain.read_exact(&mut accepted).await.unwrap();
        assert_eq!(accepted, *b"S");
        let mut upgraded = TlsConnector::from(Arc::new(client_config.clone()))
            .connect(
                ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                plain,
            )
            .await
            .unwrap();
        start_up_with(&mut upgraded, &anonymous_startup_packet()).await;
        drop(upgraded);

        let plain = TcpStream::connect(address).await.unwrap();
        let mut direct_config = client_config;
        direct_config.alpn_protocols = vec![pg_compat::POSTGRES_ALPN.to_vec()];
        let mut direct = TlsConnector::from(Arc::new(direct_config))
            .connect(
                ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                plain,
            )
            .await
            .unwrap();
        assert_eq!(
            direct.get_ref().1.alpn_protocol(),
            Some(pg_compat::POSTGRES_ALPN),
            "libpq requires ALPN on direct TLS"
        );
        start_up_with(&mut direct, &anonymous_startup_packet()).await;
        drop(direct);

        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, task).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.tls")]
fn bytes_pipelined_after_an_ssl_request_fail_the_upgrade_at_once() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (acceptor, _client_config, _certificate) = tls_pair();
        let (mut client, server) =
            connection_with_tls(&edge, Defaults, Some(TlsAcceptor::from(acceptor)), false).await;

        let mut pipelined = vec![0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];
        pipelined.extend_from_slice(&[0x16, 0x03, 0x01, 0x00, 0x05]);
        send(&mut client, &pipelined).await;
        let mut accepted = [0u8; 1];
        client.read_exact(&mut accepted).await.unwrap();
        assert_eq!(accepted, *b"S");

        let served = timeout(Duration::from_secs(5), server).await;
        assert!(
            matches!(&served, Ok(Ok(Err(error))) if error.to_string().contains("unencrypted data after SSLRequest")),
            "{served:?}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.tls")]
fn require_tls_refuses_a_plaintext_startup() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (acceptor, _client_config, _certificate) = tls_pair();
        let (mut client, server) =
            connection_with_tls(&edge, Defaults, Some(TlsAcceptor::from(acceptor)), true).await;

        send(&mut client, &startup()).await;
        let (kind, body) = receive(&mut client).await;
        assert_eq!(kind, b'E');
        assert_eq!(
            error_fields(&body),
            (
                "28000".to_string(),
                "TLS is required on this Postgres endpoint".to_string()
            )
        );
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
        assert!(matches!(
            timeout(Duration::from_secs(5), server).await,
            Ok(Ok(Ok(())))
        ));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.tls")]
fn require_tls_refuses_a_plaintext_cancel_request() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (acceptor, _client_config, _certificate) = tls_pair();
        let (mut client, server) =
            connection_with_tls(&edge, Defaults, Some(TlsAcceptor::from(acceptor)), true).await;

        let mut cancel = vec![0, 0, 0, 16, 0x04, 0xd2, 0x16, 0x2e];
        cancel.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2]);
        send(&mut client, &cancel).await;
        let (kind, body) = receive(&mut client).await;
        assert_eq!(kind, b'E');
        assert_eq!(
            error_fields(&body),
            (
                "28000".to_string(),
                "TLS is required on this Postgres endpoint".to_string()
            )
        );
        assert!(matches!(
            timeout(Duration::from_secs(5), server).await,
            Ok(Ok(Ok(())))
        ));
    })
    .unwrap();
}

#[test]
fn a_client_that_sends_nothing_is_closed_at_the_startup_deadline() {
    edge::testing::paused(|edge| async move {
        let (mut client, server) = connection(&edge, Defaults).await;
        let connected = Instant::now();

        let served = timeout(Duration::from_secs(61), server).await;
        assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
        assert!(connected.elapsed() >= Duration::from_secs(60));
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
    });
}

#[test]
fn a_query_in_flight_when_the_edge_starts_closing_completes_and_the_connection_closes() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let handlers = Gated::new();
        let (started, release) = (handlers.started.clone(), handlers.release.clone());
        let (mut client, server) = connection(scope.edge(), handlers).await;
        start_up(&mut client).await;
        send(&mut client, &message(b'Q', b"SELECT 1\0")).await;
        timeout(LIMIT, started.wait())
            .await
            .expect("the query reaches the handler");

        scope.close();
        release.set();

        assert_eq!(until_ready(&mut client).await.0, b"CZ");
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
        let served = timeout(LIMIT, server).await;
        assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
    })
    .unwrap();
}

#[test]
fn an_idle_connection_closes_at_once_when_the_edge_starts_closing() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let (mut client, server) = connection(scope.edge(), Defaults).await;
        start_up(&mut client).await;

        scope.close();

        let mut rest = Vec::new();
        timeout(LIMIT, client.read_to_end(&mut rest))
            .await
            .expect("the connection closes")
            .unwrap();
        assert!(rest.is_empty());
        let served = timeout(LIMIT, server).await;
        assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
    })
    .unwrap();
}

/// The real server's query executor holds a request until the test releases
/// it. An explicit transaction it begins is `txn`; `abandoned` says it was
/// dropped without a COMMIT or ROLLBACK. `dispatched` holds who each request
/// acted as and when its authorization runs out, as the query runner checks
/// it at dispatch. Both cascades begin, discover users, delete parents,
/// delete children and attempt commit. `CommitConflict` also looks up
/// nested `Posts` after user discovery, before either delete.
struct GatedExecutor {
    started: Arc<Event>,
    release: Arc<Event>,
    abandoned: AtomicBool,
    cascade: Option<(CascadeCase, AtomicUsize)>,
    /// The transactions of schema changes that come before the cascade's own.
    schema_changes: AtomicUsize,
    dispatched: SegQueue<(Option<String>, Option<u64>)>,
    hooks: SegQueue<storage::corekv::OnCommit>,
}

/// Run the hooks a transaction was given, as its commit does once it is
/// durable.
async fn run_commit_hooks(hooks: &SegQueue<storage::corekv::OnCommit>) {
    while let Some(hook) = hooks.pop() {
        match hook {
            storage::corekv::OnCommit::OrderedAsync(hook) => hook().await.unwrap(),
            _ => unreachable!("only the hook that publishes is registered"),
        }
    }
}

enum CascadeCase {
    Returning,
    CommitConflict,
    ChildFails,
    DiscoveryFails,
}

impl GatedExecutor {
    fn new(started: Arc<Event>, release: Arc<Event>) -> Self {
        Self {
            started,
            release,
            abandoned: AtomicBool::new(false),
            cascade: None,
            schema_changes: AtomicUsize::new(0),
            dispatched: SegQueue::new(),
            hooks: SegQueue::new(),
        }
    }

    /// One whose requests are released at once.
    fn released() -> Self {
        let release = Arc::new(Event::new());
        release.set();
        Self::new(Arc::new(Event::new()), release)
    }
}

#[async_trait]
impl QueryExecutor for GatedExecutor {
    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        assert!(self.cascade.is_none(), "cascade escaped its transaction");
        self.dispatched.push((
            request.context.identity().map(str::to_owned),
            request.context.authorization_expiration(),
        ));
        self.started.set();
        self.release.wait().await;
        QueryResponse::success(serde_json::json!({"Users": []}))
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        handle: &TransactionHandle,
    ) -> QueryResponse {
        if let Some((case, step)) = &self.cascade {
            assert_eq!(handle.as_str(), "17");
            let data = match (case, step.fetch_add(1, Ordering::SeqCst)) {
                (CascadeCase::Returning, 1) => {
                    assert!(request.query.contains("Users(filter: $filter) { name }"));
                    assert_eq!(
                        request.variables,
                        Some(serde_json::json!({"filter": {"name": {"_eq": "Ada"}}}))
                    );
                    serde_json::json!({"Users": [{"name": "Ada"}]})
                }
                (CascadeCase::Returning, 2) => {
                    assert!(request.query.contains("delete_Users(filter: $filter)"));
                    assert!(request.query.contains("{ name }"));
                    assert_eq!(
                        request.variables,
                        Some(serde_json::json!({"filter": {"name": {"_eq": "Ada"}}}))
                    );
                    serde_json::json!({"delete_Users": [{"name": "Ada"}]})
                }
                (CascadeCase::Returning, 3) => {
                    assert!(request.query.contains("delete_Posts(filter: $filter)"));
                    assert_eq!(
                        request.variables,
                        Some(serde_json::json!({"filter": {"author": {"_in": ["Ada"]}}}))
                    );
                    serde_json::json!({"delete_Posts": [{"_docID": "child"}]})
                }
                (CascadeCase::DiscoveryFails, 1) => {
                    return QueryResponse::error("Cannot query field \"Users\"");
                }
                (CascadeCase::ChildFails, 1) => {
                    serde_json::json!({"Users": [{"name": "Ada"}]})
                }
                (CascadeCase::ChildFails, 2) => {
                    serde_json::json!({"delete_Users": [{"_docID": "parent"}]})
                }
                (CascadeCase::ChildFails, 3) => {
                    assert!(request.query.contains("delete_Posts(filter: $filter)"));
                    return QueryResponse::error("Cannot query field \"delete_Posts\"");
                }
                (CascadeCase::CommitConflict, 1) => {
                    assert!(request.query.contains("Users(filter: $filter) { name }"));
                    assert_eq!(
                        request.variables,
                        Some(serde_json::json!({"filter": {"city": {"_eq": "O'York"}}}))
                    );
                    serde_json::json!({"Users": [{"name": "A\"da\\B"}, {"name": "Bob"}, {"name": "Bob"}]})
                }
                (CascadeCase::CommitConflict, phase @ (2 | 4)) => {
                    assert_eq!(
                        request.variables,
                        Some(
                            serde_json::json!({"filter": {"author": {"_in": ["A\"da\\B", "Bob"]}}})
                        )
                    );
                    if phase == 2 {
                        assert!(request.query.contains("Posts(filter: $filter) { title }"));
                        serde_json::json!({"Posts": []})
                    } else {
                        assert!(request.query.contains("delete_Posts(filter: $filter)"));
                        serde_json::json!({"delete_Posts": []})
                    }
                }
                (CascadeCase::CommitConflict, 3) => {
                    assert!(request.query.contains("delete_Users(filter: $filter)"));
                    assert_eq!(
                        request.variables,
                        Some(serde_json::json!({"filter": {"city": {"_eq": "O'York"}}}))
                    );
                    serde_json::json!({"delete_Users": [{"_docID": "parent"}]})
                }
                (_, step) => panic!("unexpected cascade request {step}: {}", request.query),
            };
            return QueryResponse::success(data);
        }
        self.execute(request).await
    }

    async fn on_abort_in_txn(
        &self,
        _context: &defra_core::RequestContext,
        _handle: &TransactionHandle,
        _callback: storage::corekv::OnAbort,
    ) -> query::Result<()> {
        Ok(())
    }

    async fn begin_txn(&self, _readonly: bool) -> query::Result<TransactionHandle> {
        let schema_change = self
            .schema_changes
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok();
        if schema_change {
            return Ok(TransactionHandle::new("18".to_owned()));
        }
        if let Some((_, step)) = &self.cascade {
            assert_eq!(step.fetch_add(1, Ordering::SeqCst), 0, "cascade retried");
        }
        Ok(TransactionHandle::new("17".to_owned()))
    }

    async fn on_commit_in_txn(
        &self,
        _context: &defra_core::RequestContext,
        handle: &TransactionHandle,
        callback: storage::corekv::OnCommit,
    ) -> query::Result<()> {
        // A block's own hook is registered by `BEGIN`, on another handle.
        if handle.as_str() == "18" {
            self.hooks.push(callback);
        }
        Ok(())
    }

    async fn commit_txn(&self, handle: &TransactionHandle) -> query::Result<()> {
        if handle.as_str() == "18" {
            run_commit_hooks(&self.hooks).await;
            return Ok(());
        }
        assert_eq!(handle.as_str(), "17");
        let (case, step) = self.cascade.as_ref().expect("unexpected commit");
        assert_eq!(
            step.fetch_add(1, Ordering::SeqCst),
            match case {
                CascadeCase::Returning => 4,
                CascadeCase::CommitConflict => 5,
                CascadeCase::ChildFails | CascadeCase::DiscoveryFails => {
                    unreachable!("a failed cascade commits nothing")
                }
            }
        );
        match case {
            CascadeCase::Returning => Ok(()),
            CascadeCase::CommitConflict => {
                Err(query::TransactionError::conflict("concurrent parent write").into())
            }
            CascadeCase::ChildFails | CascadeCase::DiscoveryFails => {
                unreachable!("a failed cascade commits nothing")
            }
        }
    }

    async fn discard_txn(&self, handle: &TransactionHandle) -> query::Result<()> {
        assert_eq!(handle.as_str(), "17");
        assert!(
            matches!(
                &self.cascade,
                Some((CascadeCase::ChildFails | CascadeCase::DiscoveryFails, _))
            ),
            "no other test rolls back"
        );
        self.abandoned.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn abandon_txn(&self, handle: &TransactionHandle) {
        assert_eq!(handle.as_str(), "17");
        self.abandoned.store(true, Ordering::SeqCst);
    }

    async fn catalog_in_txn_as(
        &self,
        _context: &defra_core::RequestContext,
        _validated: bool,
    ) -> query::Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        catalog_of(&users_schema()).await
    }

    fn collections_in_txn(
        &self,
        _context: defra_core::RequestContext,
        _handle: &TransactionHandle,
    ) -> query::Result<Arc<dyn query::CollectionProvider>> {
        Ok(Arc::new(users_schema()))
    }

    async fn schema(&self) -> query::Result<String> {
        Ok(String::new())
    }
}

#[test]
fn the_real_pg_server_drains_an_in_flight_query() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        // Reserve an ephemeral address for the server, whose listener is
        // created inside PgServer::run rather than handed to the caller.
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = reservation.local_addr().unwrap();
        drop(reservation);

        let scope = edge.scope();
        let (started, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
        let executor = Arc::new(GatedExecutor::new(started.clone(), release.clone()));
        let server = pg_compat::PgServer::new(
            address,
            executor,
            Arc::new(StaticCollectionProvider::new(vec![
                schema::CollectionVersion::new(
                    "Users",
                    "version",
                    "collection",
                    vec![schema::FieldDescription::new(
                        "field",
                        "name",
                        schema::FieldKind::Scalar(schema::ScalarKind::String),
                        schema::CType::LwwRegister,
                    )],
                ),
            ])),
            scope.edge().clone(),
        );
        let finished = Arc::new(AtomicBool::new(false));
        let finished_server = finished.clone();
        let server_task = scope.edge().spawn(async move {
            let result = server.run().await.map_err(|error| error.to_string());
            finished_server.store(true, Ordering::SeqCst);
            result
        });

        let mut client = timeout(LIMIT, async {
            loop {
                if let Ok(client) = TcpStream::connect(address).await {
                    break client;
                }
                edge.sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the server starts listening");
        anonymous_startup(&mut client).await;
        send(&mut client, &message(b'Q', b"SELECT name FROM Users\0")).await;
        timeout(LIMIT, started.wait())
            .await
            .expect("the query reaches the executor");

        scope.close();
        edge.sleep(Duration::from_millis(50)).await;
        assert!(
            !finished.load(Ordering::SeqCst),
            "the server returned while a query was in flight"
        );
        release.set();

        assert_eq!(
            timeout(LIMIT, until_ready(&mut client)).await.unwrap().0,
            b"TCZ"
        );
        let mut rest = Vec::new();
        timeout(LIMIT, client.read_to_end(&mut rest))
            .await
            .unwrap()
            .unwrap();
        assert!(rest.is_empty());
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server_task).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// A real server on a free address, serving `executor` until `scope`
/// closes, and a client connected to it.
async fn real_server(
    edge: &Edge,
    scope: &edge::Scope,
    executor: Arc<dyn QueryExecutor>,
) -> (std::net::SocketAddr, Task<Result<(), String>>) {
    server_with_schema(edge, scope, executor, Arc::new(users_schema())).await
}

/// The definitions of `provider` as a node reports its catalog: no index has
/// an execution record.
async fn catalog_of(
    provider: &dyn query::CollectionProvider,
) -> query::Result<
    Vec<(
        schema::CollectionVersion,
        rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
    )>,
> {
    let mut found = Vec::new();
    for name in provider.list_collections().await? {
        if let Some(version) = provider.get_collection(&name).await? {
            found.push(((*version).clone(), Default::default()));
        }
    }
    Ok(found)
}

fn users_schema() -> StaticCollectionProvider {
    tables_with_posts("posts")
}

/// The collections of `users_schema` that no statement makes: `Users`.
fn only_users() -> StaticCollectionProvider {
    StaticCollectionProvider::new(vec![schema::CollectionVersion::new(
        "Users",
        "version",
        "collection",
        vec![schema::FieldDescription::new(
            "field",
            "name",
            schema::FieldKind::Scalar(schema::ScalarKind::String),
            schema::CType::LwwRegister,
        )],
    )])
}

/// `users_schema` with `Posts` the collection `posts_id`.
fn tables_with_posts(posts_id: &str) -> StaticCollectionProvider {
    let table = |name: &str, collection_id: &str, columns: &[&str]| {
        schema::CollectionVersion::new(
            name,
            format!("{collection_id}-version"),
            collection_id,
            columns
                .iter()
                .map(|column| {
                    schema::FieldDescription::new(
                        format!("{collection_id}-{column}"),
                        *column,
                        schema::FieldKind::Scalar(schema::ScalarKind::String),
                        schema::CType::LwwRegister,
                    )
                })
                .collect(),
        )
    };
    StaticCollectionProvider::new(vec![
        schema::CollectionVersion::new(
            "Users",
            "version",
            "collection",
            vec![schema::FieldDescription::new(
                "field",
                "name",
                schema::FieldKind::Scalar(schema::ScalarKind::String),
                schema::CType::LwwRegister,
            )],
        ),
        table("Posts", posts_id, &["title", "author"]),
        table("Comments", "comments", &["post"]),
    ])
}

async fn server_with_schema(
    edge: &Edge,
    scope: &edge::Scope,
    executor: Arc<dyn QueryExecutor>,
    collections: Arc<dyn query::CollectionProvider>,
) -> (std::net::SocketAddr, Task<Result<(), String>>) {
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
    let server = pg_compat::PgServer::new(address, executor, collections, scope.edge().clone());
    let task = scope
        .edge()
        .spawn(async move { server.run().await.map_err(|error| error.to_string()) });
    timeout(LIMIT, async {
        while TcpStream::connect(address).await.is_err() {
            edge.sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the server starts listening");
    (address, task)
}

/// A token `signer` signs for `audience` that expires at `exp`.
fn token_expiring_at(signer: &identity::RawIdentity, audience: &str, exp: u64) -> String {
    use identity::Identity as _;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let claims = serde_json::json!({
        "sub": signer.pub_key().to_hex_string(),
        "iss": signer.did().unwrap().to_string(),
        "exp": exp,
        "nbf": now - 600,
        "iat": now - 600,
        "aud": [audience],
        "key_type": "ed25519",
    });
    String::from_utf8(identity::sign_claims(signer, &claims).unwrap()).unwrap()
}

/// Logs in to `address` as `did` with `token`: the connection, and the kinds
/// of the messages answering the login with the body of the first.
async fn login(
    address: std::net::SocketAddr,
    did: &str,
    token: &str,
) -> (TcpStream, Vec<u8>, Vec<u8>) {
    let mut client = TcpStream::connect(address).await.unwrap();
    let mut body = 196_608u32.to_be_bytes().to_vec();
    body.extend_from_slice(format!("user\0{did}\0database\0test\0\0").as_bytes());
    let mut startup = (body.len() as u32 + 4).to_be_bytes().to_vec();
    startup.extend_from_slice(&body);
    send(&mut client, &startup).await;
    let mut asked = [0u8; 9];
    timeout(LIMIT, client.read_exact(&mut asked))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        asked, *b"R\0\0\0\x08\0\0\0\x03",
        "the server asks for the token"
    );
    send(&mut client, &message(b'p', format!("{token}\0").as_bytes())).await;
    let (kinds, first) = timeout(LIMIT, until_ready(&mut client)).await.unwrap();
    (client, kinds, first)
}

async fn anonymous_startup(client: &mut TcpStream) {
    let mut body = 196_608u32.to_be_bytes().to_vec();
    body.extend_from_slice(b"user\0anonymous\0database\0test\0\0");
    let mut startup = (body.len() as u32 + 4).to_be_bytes().to_vec();
    startup.extend_from_slice(&body);
    send(client, &startup).await;
    timeout(LIMIT, until_ready(client))
        .await
        .expect("the server completes startup");
}

#[test]
#[mantra_macros::req_test("defra.pgwire.frame.budget")]
fn a_full_listener_keeps_its_clients_and_refuses_an_extra_socket() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let (address, server) = real_server(&edge, &scope, Arc::new(UnusedExecutor)).await;
        let mut held = Vec::with_capacity(pg_compat::PgServer::MAX_CONNECTIONS);
        for _ in 0..pg_compat::PgServer::MAX_CONNECTIONS {
            let mut client = TcpStream::connect(address).await.unwrap();
            anonymous_startup(&mut client).await;
            held.push(client);
        }
        let mut extra = TcpStream::connect(address).await.unwrap();
        assert_eq!(
            timeout(LIMIT, extra.read(&mut [0])).await.unwrap().unwrap(),
            0
        );
        let mut active = held.pop().unwrap();
        send(&mut active, &sync_message()).await;
        assert_eq!(timeout(LIMIT, receive(&mut active)).await.unwrap().0, b'Z');
        shut_down(scope, active, server).await;
    })
    .unwrap();
}

/// Runs `sql` on `client`: the kinds of the messages answering it and the
/// body of the first.
async fn statement(client: &mut TcpStream, sql: &str) -> (Vec<u8>, Vec<u8>) {
    send(client, &message(b'Q', format!("{sql}\0").as_bytes())).await;
    timeout(LIMIT, until_ready(client)).await.unwrap()
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.values_batch")]
fn resumed_upsert_counts_all_returned_rows_in_each_portal() {
    struct Users {
        losing: bool,
    }

    #[async_trait]
    impl QueryExecutor for Users {
        async fn execute_atomic(
            &self,
            _: defra_core::RequestContext,
            operation: query::executor::AtomicOperation,
        ) -> query::Result<serde_json::Value> {
            // The first attempt has a different RETURNING stream. Its
            // uncommitted rows and tag must never reach the portal.
            operation(Arc::new(Users { losing: true })).await?;
            operation(Arc::new(Users { losing: false })).await
        }

        async fn execute(&self, request: QueryRequest) -> QueryResponse {
            if self.losing {
                return QueryResponse::success(serde_json::json!({"Users": [{"name":"old"}]}));
            }
            if request.query.contains("add_Users") {
                let name = ["Ada", "Bob"]
                    .into_iter()
                    .find(|name| request.query.contains(*name))
                    .unwrap();
                QueryResponse::success(serde_json::json!({"add_Users": [{"name": name}]}))
            } else {
                QueryResponse::success(serde_json::json!({"Users": []}))
            }
        }

        async fn execute_in_txn(&self, _: QueryRequest, _: &TransactionHandle) -> QueryResponse {
            panic!("implicit upsert used an explicit transaction")
        }

        async fn on_abort_in_txn(
            &self,
            _context: &defra_core::RequestContext,
            _handle: &TransactionHandle,
            _callback: storage::corekv::OnAbort,
        ) -> query::Result<()> {
            Ok(())
        }

        async fn on_commit_in_txn(
            &self,
            _context: &defra_core::RequestContext,
            _handle: &TransactionHandle,
            _callback: storage::corekv::OnCommit,
        ) -> query::Result<()> {
            Ok(())
        }

        async fn begin_txn(&self, _: bool) -> query::Result<TransactionHandle> {
            Ok(TransactionHandle::new("batch".to_owned()))
        }

        async fn commit_txn(&self, _: &TransactionHandle) -> query::Result<()> {
            Ok(())
        }

        async fn discard_txn(&self, _: &TransactionHandle) -> query::Result<()> {
            panic!("unexpected rollback")
        }

        fn abandon_txn(&self, _: &TransactionHandle) {
            panic!("unexpected abandonment")
        }

        async fn schema(&self) -> query::Result<String> {
            Ok(String::new())
        }
    }

    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let (address, server) = real_server(&edge, &scope, Arc::new(Users { losing: false })).await;
        let mut client = TcpStream::connect(address).await.unwrap();
        anonymous_startup(&mut client).await;

        let sql = b"q\0INSERT INTO Users (name) VALUES ('Ada'), ('Bob') \
                    ON CONFLICT (name) DO NOTHING RETURNING name\0\0\0";
        let bind = (b'B', b"p\0q\0\0\0\0\0\0\0".as_slice());
        let one = (b'E', b"p\0\0\0\0\x01".as_slice());
        let all = (b'E', b"p\0\0\0\0\0".as_slice());
        let mut request = Vec::new();
        for (kind, body) in [
            (b'P', sql.as_slice()),
            bind,
            one,
            // Interleave another portal, fetching exactly its row count.
            (b'B', b"r\0q\0\0\0\0\0\0\0"),
            (b'E', b"r\0\0\0\0\x02"),
            all,
            (b'E', b"r\0\0\0\0\0"),
            // Abandon a partial result and reuse the same portal name.
            bind,
            one,
            (b'C', b"Pp\0"),
            bind,
            all,
            (b'S', b""),
        ] {
            request.extend(message(kind, body));
        }
        send(&mut client, &request).await;

        let ada = (b'D', b"\0\x01\0\0\0\x03Ada".as_slice());
        let bob = (b'D', b"\0\x01\0\0\0\x03Bob".as_slice());
        let suspended = (b's', b"".as_slice());
        let complete = (b'C', b"INSERT 0 2\0".as_slice());
        let bound = (b'2', b"".as_slice());
        for expected in [
            (b'1', b"".as_slice()),
            bound,
            ada,
            suspended,
            bound,
            ada,
            bob,
            suspended,
            bob,
            complete,
            complete,
            bound,
            ada,
            suspended,
            (b'3', b""),
            bound,
            ada,
            bob,
            complete,
            (b'Z', b"I"),
        ] {
            let (kind, body) = timeout(LIMIT, receive(&mut client)).await.unwrap();
            assert_eq!((kind, body.as_slice()), expected);
        }
        timeout(LIMIT, check_paging_limits(&mut client))
            .await
            .unwrap();
        drop(client);
        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

async fn check_paging_limits(client: &mut TcpStream) {
    let mut request = Vec::new();
    for i in 0..128 {
        request.extend(message(b'B', format!("p{i}\0q\0\0\0\0\0\0\0").as_bytes()));
        request.extend(message(b'E', format!("p{i}\0\0\0\0\x01").as_bytes()));
    }
    // Resuming a portal at capacity must not require a new slot.
    request.extend(message(b'E', b"p0\0\0\0\0\x01"));
    request.extend(message(b'B', b"overflow\0q\0\0\0\0\0\0\0"));
    request.extend(message(b'E', b"overflow\0\0\0\0\x01"));
    request.extend(message(b'S', b""));
    send(client, &request).await;
    for _ in 0..128 {
        for &tag in b"2Ds" {
            assert_eq!(receive(client).await.0, tag);
        }
    }
    for &tag in b"Ds2" {
        assert_eq!(receive(client).await.0, tag);
    }
    let (tag, body) = receive(client).await;
    assert_eq!(tag, b'E');
    assert!(body.windows(7).any(|field| field == b"C54000\0"));
    assert_eq!(receive(client).await.0, b'Z');

    // Recovery Sync releases every slot. The name limit is measured in bytes.
    for (size, expected) in [(1024, b'D'), (1025, b'E')] {
        let name = "x".repeat(size);
        request.clear();
        request.extend(message(b'B', format!("{name}\0q\0\0\0\0\0\0\0").as_bytes()));
        request.extend(message(b'E', format!("{name}\0\0\0\0\x01").as_bytes()));
        request.extend(message(b'S', b""));
        send(client, &request).await;
        assert_eq!(receive(client).await.0, b'2');
        let (tag, body) = receive(client).await;
        assert_eq!(tag, expected);
        if tag == b'D' {
            assert_eq!(receive(client).await.0, b's');
        } else {
            assert!(body.windows(7).any(|field| field == b"C54000\0"));
        }
        assert_eq!(receive(client).await.0, b'Z');
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.values_batch")]
fn delete_returning_survives_collection_removal_after_dispatch() {
    struct UntilDispatch(Arc<GatedExecutor>, StaticCollectionProvider);

    #[async_trait]
    impl query::CollectionProvider for UntilDispatch {
        async fn get_collection(
            &self,
            name: &str,
        ) -> query::Result<Option<Arc<schema::CollectionVersion>>> {
            let (_, step) = self.0.cascade.as_ref().unwrap();
            if step.load(Ordering::SeqCst) <= 1 {
                self.1.get_collection(name).await
            } else {
                Ok(None)
            }
        }

        async fn list_collections(&self) -> query::Result<Vec<String>> {
            self.1.list_collections().await
        }
    }

    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor {
            cascade: Some((CascadeCase::Returning, AtomicUsize::new(0))),
            schema_changes: AtomicUsize::new(1),
            ..GatedExecutor::released()
        });
        let collections = Arc::new(UntilDispatch(executor.clone(), users_schema()));
        let (address, server) =
            server_with_schema(&edge, &scope, executor.clone(), collections).await;
        let mut client = TcpStream::connect(address).await.unwrap();
        anonymous_startup(&mut client).await;
        let alter =
            "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
        assert_eq!(statement(&mut client, alter).await.0, b"CZ");
        send(
            &mut client,
            &message(
                b'Q',
                b"DELETE FROM Users WHERE name = 'Ada' RETURNING name\0",
            ),
        )
        .await;
        assert_eq!(receive(&mut client).await.0, b'T');
        let (tag, row) = receive(&mut client).await;
        assert_eq!(tag, b'D');
        assert_eq!(&row[6..], b"Ada");
        assert_eq!(receive(&mut client).await, (b'C', b"DELETE 1\0".to_vec()));
        assert_eq!(receive(&mut client).await.0, b'Z');
        let (_, step) = executor.cascade.as_ref().unwrap();
        assert_eq!(step.load(Ordering::SeqCst), 5);
        drop(client);
        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// Drive the real SQL handler through a failure on the second row's
/// existence check. Every issued operation must share the batch handle.
#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.values_batch")]
fn failed_upsert_batch_never_commits_its_prefix() {
    #[derive(Clone, Copy, Default, PartialEq)]
    enum Failure {
        #[default]
        Lookup,
        DenyLookup,
        RefuseLookup,
        RefuseNode,
        RefuseRetry,
        DenyMutation,
        DenyRetry,
        Conflict,
        Exhausted,
        Commit,
    }
    use Failure::*;

    #[derive(Clone, Default)]
    struct Batch {
        owner: String,
        failure: Failure,
        calls: Arc<AtomicUsize>,
        discarded: Arc<AtomicBool>,
        abandoned: Arc<AtomicBool>,
    }

    #[async_trait]
    impl QueryExecutor for Batch {
        async fn execute_atomic(
            &self,
            context: defra_core::RequestContext,
            operation: query::executor::AtomicOperation,
        ) -> query::Result<serde_json::Value> {
            assert_eq!(context.identity(), Some(self.owner.as_str()));
            let result = operation(Arc::new(self.clone())).await;
            if self.failure == RefuseRetry {
                assert!(result.is_err());
                return Err(query::QueryError::access_refused("retry access refused"));
            }
            if self.failure == DenyRetry {
                assert!(result.is_err());
                return Err(query::QueryError::permission_denied(
                    "retry authorization expired",
                ));
            }
            let result = result?;
            assert_eq!(result, serde_json::Value::Null);
            Err(match self.failure {
                Conflict => query::QueryError::transaction_conflict("commit conflict"),
                Exhausted => {
                    query::QueryError::transaction_retry_exhausted("retry attempts exhausted")
                }
                Commit => query::QueryError::execution("commit refused"),
                _ => panic!("a failed operation must not reach commit"),
            })
        }

        async fn execute(&self, request: QueryRequest) -> QueryResponse {
            assert_eq!(request.context.identity(), Some(self.owner.as_str()));
            assert_eq!(request.identity.as_ref().unwrap().to_string(), self.owner);
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            match call {
                0 => {
                    assert!(request.query.contains("Users") && !request.query.contains("add_"));
                    QueryResponse::success(serde_json::json!({"Users": []}))
                }
                1 if self.failure == DenyMutation => {
                    QueryResponse::error(query::QueryResponseError::from_query_error(
                        query::QueryError::permission_denied("mutation refused"),
                    ))
                }
                1 => {
                    assert!(request.query.contains("add_Users"));
                    QueryResponse::success(serde_json::json!({"add_Users": [{"name":"Ada"}]}))
                }
                2 if self.failure == RefuseLookup => {
                    QueryResponse::error(query::QueryResponseError::from_query_error(
                        query::QueryError::access_refused("lookup access refused"),
                    ))
                }
                2 if self.failure == RefuseNode => QueryResponse::error(
                    "not authorized to perform operation. Permission: get-collection",
                ),
                2 if self.failure == DenyLookup => {
                    QueryResponse::error(query::QueryResponseError::from_query_error(
                        query::QueryError::permission_denied("lookup refused"),
                    ))
                }
                2 if matches!(self.failure, Commit | Exhausted | Conflict) => {
                    QueryResponse::success(serde_json::json!({"Users": [{"name":"Bob"}]}))
                }
                2 => QueryResponse::error("second lookup failed"),
                _ => panic!("unexpected query after the second lookup"),
            }
        }

        async fn execute_in_txn(
            &self,
            request: QueryRequest,
            handle: &TransactionHandle,
        ) -> QueryResponse {
            assert_eq!(handle.as_str(), "batch");
            self.execute(request).await
        }

        async fn on_abort_in_txn(
            &self,
            _context: &defra_core::RequestContext,
            _handle: &TransactionHandle,
            _callback: storage::corekv::OnAbort,
        ) -> query::Result<()> {
            Ok(())
        }

        async fn on_commit_in_txn(
            &self,
            _context: &defra_core::RequestContext,
            _handle: &TransactionHandle,
            _callback: storage::corekv::OnCommit,
        ) -> query::Result<()> {
            Ok(())
        }

        async fn begin_txn(&self, _: bool) -> query::Result<TransactionHandle> {
            assert_eq!(
                defra_core::RequestContext::ambient().identity(),
                Some(self.owner.as_str())
            );
            Ok(TransactionHandle::new("batch".to_owned()))
        }

        async fn commit_txn(&self, _: &TransactionHandle) -> query::Result<()> {
            assert!(self.failure == Commit);
            assert_eq!(
                defra_core::RequestContext::ambient().identity(),
                Some(self.owner.as_str())
            );
            Err(query::TransactionError::execution("commit refused").into())
        }

        async fn discard_txn(&self, handle: &TransactionHandle) -> query::Result<()> {
            assert_eq!(handle.as_str(), "batch");
            assert_eq!(
                defra_core::RequestContext::ambient().identity(),
                Some(self.owner.as_str())
            );
            assert!(!self.discarded.swap(true, Ordering::SeqCst));
            Ok(())
        }

        fn abandon_txn(&self, _: &TransactionHandle) {
            assert!(!self.abandoned.swap(true, Ordering::SeqCst));
        }

        async fn schema(&self) -> query::Result<String> {
            Ok(String::new())
        }
    }

    let edge = edge::testing::edge();
    edge.block_on(async {
        for (explicit, failure, single) in [
            (false, Lookup, false),
            (false, DenyRetry, false),
            (false, DenyLookup, false),
            (false, RefuseLookup, false),
            (true, RefuseLookup, false),
            (false, RefuseNode, false),
            (true, RefuseNode, false),
            (false, RefuseRetry, false),
            (false, DenyMutation, false),
            (false, Conflict, false),
            (false, Exhausted, false),
            (true, Lookup, false),
            (false, Commit, false),
            (true, Commit, false),
            (false, Commit, true),
        ] {
            let fail_commit = matches!(failure, Commit | Exhausted | Conflict);
            let scope = edge.scope();
            let (signer, did, now) = alice();
            let batch = Arc::new(Batch {
                owner: did.clone(),
                failure,
                ..Batch::default()
            });
            let (address, server) = real_server(&edge, &scope, batch.clone()).await;
            let token = token_expiring_at(&signer, &address.to_string(), now + 300);
            let (mut client, _, _) = login(address, &did, &token).await;
            if explicit {
                assert_eq!(statement(&mut client, "BEGIN").await.0, b"CZ");
            }
            let sql = if single {
                "INSERT INTO Users (name) VALUES ('Ada') ON CONFLICT (name) DO UPDATE SET name = 'A'"
            } else {
                "INSERT INTO Users (name) VALUES ('Ada'), ('Bob') ON CONFLICT (name) DO NOTHING"
            };
            let (kinds, error) = statement(&mut client, sql).await;
            let (kinds, error) = if explicit && fail_commit {
                assert_eq!(kinds, b"CZ");
                statement(&mut client, "COMMIT").await
            } else {
                (kinds, error)
            };
            assert_eq!(kinds, b"EZ");
            let (code, message) = match failure {
                DenyRetry => {
                    assert!(!String::from_utf8_lossy(&error).contains("second lookup failed"));
                    ("C42501", "retry authorization expired")
                }
                DenyLookup => ("C42501", "lookup refused"),
                RefuseLookup => ("C42501", "lookup access refused"),
                RefuseNode => ("C42501", "not authorized to perform operation. Permission: get-collection"),
                RefuseRetry => ("C42501", "retry access refused"),
                DenyMutation => ("C42501", "mutation refused"),
                Conflict => ("C40001", "commit conflict"),
                Exhausted => ("C40001", "retry attempts exhausted"),
                Commit => {
                    if explicit {
                        assert!(String::from_utf8_lossy(&error).contains("transaction closed after failed commit: "));
                    }
                    ("CXX000", "commit refused")
                }
                Lookup => ("CXX000", "second lookup failed"),
            };
            assert!(error.split(|b| *b == 0).any(|field| field == code.as_bytes()), "{:?}", String::from_utf8_lossy(&error));
            assert!(String::from_utf8_lossy(&error).contains(message));
            if fail_commit {
                assert_eq!(statement(&mut client, "SELECT 1").await.0, b"TDCZ");
            } else if explicit {
                let (kinds, error) = statement(&mut client, "SELECT name FROM Users").await;
                assert_eq!(kinds, b"EZ");
                assert!(error.split(|b| *b == 0).any(|field| field == b"C25P02"));
                assert_eq!(statement(&mut client, "COMMIT").await.1, b"ROLLBACK\0");
            }
            assert_eq!(batch.calls.load(Ordering::SeqCst), if single || failure == DenyMutation { 2 } else { 3 });
            assert_eq!(batch.discarded.load(Ordering::SeqCst), explicit && !fail_commit);
            assert_eq!(batch.abandoned.load(Ordering::SeqCst), explicit && fail_commit);
            drop(client);
            scope.close();
            assert!(scope.drain(LIMIT).await.is_complete());
            assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
        }
    })
    .unwrap();
}

/// Logs in to `address` as `did` with `token`, then runs one statement: the
/// kinds of the messages answering it and the body of the first.
async fn statement_after_login(
    address: std::net::SocketAddr,
    did: &str,
    token: &str,
) -> (Vec<u8>, Vec<u8>) {
    let (mut client, kinds, _) = login(address, did, token).await;
    assert_eq!(kinds.first(), Some(&b'R'), "the login is accepted");
    statement(&mut client, "SELECT name FROM Users").await
}

/// Drive a lost commit through the real listener without depending on the
/// timing of a second writer. A second attempt fails the executor assertion.
#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.walk", "defra.pg_compat.cascade.parents")]
fn cascade_commit_conflict_is_reported_without_retry() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor {
            cascade: Some((CascadeCase::CommitConflict, AtomicUsize::new(0))),
            schema_changes: AtomicUsize::new(2),
            ..GatedExecutor::released()
        });
        let (address, server) = real_server(&edge, &scope, executor.clone()).await;
        let (signer, did, now) = alice();
        let token = token_expiring_at(&signer, &address.to_string(), now + 300);
        let (mut client, _, _) = login(address, &did, &token).await;
        let alter =
            "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
        assert_eq!(statement(&mut client, alter).await.0, b"CZ");
        let nested =
            "ALTER TABLE Comments ADD FOREIGN KEY (post) REFERENCES Posts(title) ON DELETE CASCADE";
        assert_eq!(statement(&mut client, nested).await.0, b"CZ");
        let (tags, error) =
            statement(&mut client, "DELETE FROM Users WHERE city = 'O''York'").await;
        assert_eq!(tags, b"EZ");
        let mut fields = error.split(|b| *b == 0);
        assert!(fields.clone().any(|field| field == b"CXX000"));
        assert!(fields.clone().any(|field| field == b"SERROR"));
        assert!(fields.any(|field| field == b"Mtransaction conflict: concurrent parent write"));
        let (_, step) = executor.cascade.as_ref().unwrap();
        assert_eq!(step.load(Ordering::SeqCst), 6);
        assert!(executor.abandoned.load(Ordering::SeqCst));
        drop(client);
        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// A child delete that fails after the parent delete succeeded fails the
/// statement and rolls the transaction back, which commits nothing.
#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.walk", "defra.pg_compat.cascade.parents")]
fn a_cascade_whose_child_delete_fails_fails_the_statement_and_rolls_it_back() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor {
            cascade: Some((CascadeCase::ChildFails, AtomicUsize::new(0))),
            schema_changes: AtomicUsize::new(1),
            ..GatedExecutor::released()
        });
        let (address, server) = real_server(&edge, &scope, executor.clone()).await;
        let (signer, did, now) = alice();
        let token = token_expiring_at(&signer, &address.to_string(), now + 300);
        let (mut client, _, _) = login(address, &did, &token).await;
        let alter =
            "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
        assert_eq!(statement(&mut client, alter).await.0, b"CZ");
        let (tags, error) = statement(&mut client, "DELETE FROM Users WHERE name = 'Ada'").await;
        assert_eq!(tags, b"EZ");
        let mut fields = error.split(|b| *b == 0);
        assert!(fields.clone().any(|field| field == b"CXX000"));
        assert!(
            fields.any(|field| String::from_utf8_lossy(field)
                .starts_with("MCASCADE delete on Posts failed after the root DELETE succeeded: ")),
            "{error:?}"
        );
        let (_, step) = executor.cascade.as_ref().unwrap();
        assert_eq!(step.load(Ordering::SeqCst), 4);
        assert!(executor.abandoned.load(Ordering::SeqCst));
        drop(client);
        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// In an explicit transaction a failed discovery aborts the block, and a
/// failed child delete leaves it open with the earlier deletes staged.
#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.walk")]
fn a_failed_cascade_aborts_or_keeps_open_the_transaction_it_runs_in() {
    for (case, status, steps) in [
        (CascadeCase::DiscoveryFails, b'E', 2),
        (CascadeCase::ChildFails, b'T', 4),
    ] {
        let edge = edge::testing::edge();
        edge.block_on(async {
            let scope = edge.scope();
            let executor = Arc::new(GatedExecutor {
                cascade: Some((case, AtomicUsize::new(0))),
                schema_changes: AtomicUsize::new(1),
                ..GatedExecutor::released()
            });
            let (address, server) = real_server(&edge, &scope, executor.clone()).await;
            let (signer, did, now) = alice();
            let token = token_expiring_at(&signer, &address.to_string(), now + 300);
            let (mut client, _, _) = login(address, &did, &token).await;
            let alter = "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
            assert_eq!(statement(&mut client, alter).await.0, b"CZ");
            assert_eq!(statement(&mut client, "BEGIN").await.0, b"CZ");
            send(
                &mut client,
                &message(b'Q', b"DELETE FROM Users WHERE name = 'Ada'\0"),
            )
            .await;
            let (tag, error) = receive(&mut client).await;
            assert_eq!(tag, b'E');
            assert!(error.split(|b| *b == 0).any(|field| field == b"CXX000"));
            assert_eq!(receive(&mut client).await, (b'Z', vec![status]));
            assert_eq!(statement(&mut client, "ROLLBACK").await.0, b"CZ");
            let (_, step) = executor.cascade.as_ref().unwrap();
            assert_eq!(step.load(Ordering::SeqCst), steps);
            drop(client);
            scope.close();
            assert!(scope.drain(LIMIT).await.is_complete());
            assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
        })
        .unwrap();
    }
}

/// What runs once a table has been added.
type OnAdd = Box<dyn Fn(&PatchGate) + Send + Sync>;

/// An executor that answers a cascade with one parent row and one child row,
/// records what it was asked, and refuses `patch-collection` on one
/// collection to one identity, and to everyone on `withdrawn_on` once
/// `withdrawn`.
struct PatchGate {
    refused: (String, &'static str),
    withdrawn: AtomicBool,
    withdrawn_on: &'static str,
    queries: SegQueue<String>,
    /// The collections a transaction sees.
    snapshot: Arc<dyn query::CollectionProvider>,
    /// The tables made, and what making one changes.
    added: AtomicUsize,
    on_add: Option<OnAdd>,
    hooks: SegQueue<storage::corekv::OnCommit>,
}

impl PatchGate {
    fn new(identity: &str, collection_id: &'static str) -> Self {
        Self {
            refused: (identity.to_owned(), collection_id),
            withdrawn: AtomicBool::new(false),
            withdrawn_on: "none",
            queries: SegQueue::new(),
            snapshot: Arc::new(users_schema()),
            added: AtomicUsize::new(0),
            on_add: None,
            hooks: SegQueue::new(),
        }
    }

    /// What making a table does to the node.
    fn on_add(mut self, change: impl Fn(&PatchGate) + Send + Sync + 'static) -> Self {
        self.on_add = Some(Box::new(change));
        self
    }

    /// The collection whose `patch-collection` permission `withdrawn` takes
    /// from everyone.
    fn withdrawing(mut self, collection: &'static str) -> Self {
        self.withdrawn_on = collection;
        self
    }

    fn with_snapshot(mut self, snapshot: Arc<dyn query::CollectionProvider>) -> Self {
        self.snapshot = snapshot;
        self
    }

    /// Whether a delete of `Posts` was made since this was last asked.
    fn deleted_posts(&self) -> bool {
        std::iter::from_fn(|| self.queries.pop())
            .collect::<Vec<_>>()
            .iter()
            .any(|query| query.contains("delete_Posts"))
    }

    fn answer(&self, request: QueryRequest) -> QueryResponse {
        let data = match request.query.as_str() {
            query if query.contains("delete_Posts") => {
                serde_json::json!({"delete_Posts": [{"_docID": "child"}]})
            }
            query if query.contains("delete_Users") => {
                serde_json::json!({"delete_Users": [{"name": "Ada"}]})
            }
            query if query.contains("Posts(") => serde_json::json!({"Posts": []}),
            _ => serde_json::json!({"Users": [{"name": "Ada"}]}),
        };
        self.queries.push(request.query);
        QueryResponse::success(data)
    }
}

#[async_trait]
impl QueryExecutor for PatchGate {
    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        self.answer(request)
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        _handle: &TransactionHandle,
    ) -> QueryResponse {
        self.answer(request)
    }

    async fn on_abort_in_txn(
        &self,
        _context: &defra_core::RequestContext,
        _handle: &TransactionHandle,
        _callback: storage::corekv::OnAbort,
    ) -> query::Result<()> {
        Ok(())
    }

    async fn begin_txn(&self, _readonly: bool) -> query::Result<TransactionHandle> {
        Ok(TransactionHandle::new("42".to_owned()))
    }

    async fn on_commit_in_txn(
        &self,
        _context: &defra_core::RequestContext,
        _handle: &TransactionHandle,
        callback: storage::corekv::OnCommit,
    ) -> query::Result<()> {
        self.hooks.push(callback);
        Ok(())
    }

    async fn commit_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        run_commit_hooks(&self.hooks).await;
        Ok(())
    }

    async fn discard_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Ok(())
    }

    fn abandon_txn(&self, _handle: &TransactionHandle) {}

    fn collections_in_txn(
        &self,
        _context: defra_core::RequestContext,
        _handle: &TransactionHandle,
    ) -> query::Result<Arc<dyn query::CollectionProvider>> {
        Ok(self.snapshot.clone())
    }

    async fn schema(&self) -> query::Result<String> {
        Ok(String::new())
    }

    async fn get_collections_as(
        &self,
        _context: &defra_core::RequestContext,
        _selector: &schema::CollectionSelector,
    ) -> query::Result<Vec<schema::CollectionVersion>> {
        let mut found = Vec::new();
        for name in self.snapshot.list_collections().await? {
            if let Some(version) = self.snapshot.get_collection(&name).await? {
                found.push((*version).clone());
            }
        }
        Ok(found)
    }

    async fn add_collection_as(
        &self,
        _context: &defra_core::RequestContext,
        _sdl: &str,
        _if_exists: schema::IfExists,
    ) -> query::Result<Vec<schema::CollectionVersion>> {
        self.added.fetch_add(1, Ordering::SeqCst);
        if let Some(change) = &self.on_add {
            change(self);
        }
        Ok(Vec::new())
    }

    async fn catalog_in_txn_as(
        &self,
        _context: &defra_core::RequestContext,
        _validated: bool,
    ) -> query::Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        catalog_of(self.snapshot.as_ref()).await
    }

    async fn check_node_access_as(
        &self,
        context: &defra_core::RequestContext,
        permission: acp::nac::NodePermission,
    ) -> query::Result<()> {
        let (identity, collection) = &self.refused;
        let withdrawn = self.withdrawn.load(Ordering::SeqCst);
        if permission == acp::nac::NodePermission::CollectionPatch
            && (withdrawn && self.withdrawn_on == "node"
                || context.identity() == Some(identity.as_str()) && *collection == "node")
        {
            return Err(query::QueryError::access_refused(
                "not authorized to perform operation. Permission: patch-collection",
            ));
        }
        Ok(())
    }

    async fn check_collection_access_as(
        &self,
        context: &defra_core::RequestContext,
        collection_id: &str,
        permission: acp::nac::NodePermission,
    ) -> query::Result<()> {
        let (identity, collection) = &self.refused;
        let withdrawn = self.withdrawn.load(Ordering::SeqCst);
        if permission == acp::nac::NodePermission::CollectionPatch
            && (withdrawn && collection_id == self.withdrawn_on
                || context.identity() == Some(identity.as_str()) && collection_id == *collection)
        {
            return Err(query::QueryError::access_refused(
                "not authorized to perform operation. Permission: patch-collection",
            ));
        }
        Ok(())
    }
}

/// A collection set that is `before` until it is rebound, `after` until it is
/// settled, and the set where `Posts` is the collection `posts` once it is.
struct Rebinding {
    before: StaticCollectionProvider,
    after: StaticCollectionProvider,
    settled: StaticCollectionProvider,
    state: AtomicUsize,
}

impl Rebinding {
    fn new(before: StaticCollectionProvider, after: StaticCollectionProvider) -> Self {
        Self {
            before,
            after,
            settled: tables_with_posts("posts"),
            state: AtomicUsize::new(0),
        }
    }

    fn rebind(&self) {
        self.state.store(1, Ordering::SeqCst);
    }

    fn settle(&self) {
        self.state.store(2, Ordering::SeqCst);
    }

    fn current(&self) -> &StaticCollectionProvider {
        match self.state.load(Ordering::SeqCst) {
            0 => &self.before,
            1 => &self.after,
            _ => &self.settled,
        }
    }
}

#[async_trait]
impl query::CollectionProvider for Rebinding {
    async fn get_collection(
        &self,
        name: &str,
    ) -> query::Result<Option<Arc<schema::CollectionVersion>>> {
        query::CollectionProvider::get_collection(self.current(), name).await
    }

    async fn list_collections(&self) -> query::Result<Vec<String>> {
        query::CollectionProvider::list_collections(self.current()).await
    }
}

/// A reference that makes a delete of one table remove rows of another is a
/// change to both: whoever may not patch either collection cannot register
/// one, however it is written, and a statement that registers none leaves
/// none behind. Another session's `DELETE` follows exactly the references
/// that were allowed.
#[test]
#[mantra_macros::req_test("defra.pg_compat.foreign_key_access")]
fn a_cascading_reference_needs_the_permission_that_changes_both_tables() {
    const ALTER: &str =
        "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
    const CREATE: &str =
        "CREATE TABLE Posts (title TEXT, author TEXT REFERENCES Users(name) ON DELETE CASCADE)";
    const CREATE_NEW: &str =
        "CREATE TABLE Reviews (title TEXT, author TEXT REFERENCES Users(name) ON DELETE CASCADE)";
    const DELETE: &str = "DELETE FROM Users WHERE name = 'Ada'";

    let edge = edge::testing::edge();
    edge.block_on(async {
        for refused_on in ["collection", "posts"] {
            let scope = edge.scope();
            let (author_key, author, now) = alice();
            let (deleter_key, deleter, _) = alice();
            let executor = Arc::new(PatchGate::new(&author, refused_on));
            let (address, server) =
                server_with_schema(&edge, &scope, executor.clone(), Arc::new(users_schema())).await;
            let audience = address.to_string();
            let (mut author_client, _, _) = login(
                address,
                &author,
                &token_expiring_at(&author_key, &audience, now + 300),
            )
            .await;
            let (mut deleter_client, _, _) = login(
                address,
                &deleter,
                &token_expiring_at(&deleter_key, &audience, now + 300),
            )
            .await;

            // A new table is checked as its creation is, so only a reference to
            // a table that exists is checked in a `CREATE TABLE`.
            let attempts: &[&str] = match refused_on {
                "posts" => &[ALTER],
                _ => &[ALTER, CREATE_NEW],
            };
            for sql in attempts.iter().copied() {
                let (kinds, error) = statement(&mut author_client, sql).await;
                assert_eq!(kinds, b"EZ", "{refused_on}: {sql}");
                let (code, message) = error_fields(&error);
                assert_eq!(code, "42501", "{refused_on}: {message}");
            }
            assert_eq!(executor.added.load(Ordering::SeqCst), 0, "{refused_on}");

            // A table that exists is not created again, and its statement
            // registers no reference.
            let (kinds, error) = statement(&mut deleter_client, CREATE).await;
            assert_eq!(kinds, b"EZ", "{refused_on}");
            assert_eq!(error_fields(&error).0, "42P07", "{refused_on}");
            assert_eq!(executor.added.load(Ordering::SeqCst), 0, "{refused_on}");

            assert_eq!(statement(&mut deleter_client, DELETE).await.0, b"CZ");
            assert!(
                !executor.deleted_posts(),
                "{refused_on}: a refused reference cascaded"
            );

            // The reference the permitted identity registers is followed.
            assert_eq!(statement(&mut deleter_client, ALTER).await.0, b"CZ");
            assert_eq!(statement(&mut deleter_client, DELETE).await.0, b"CZ");
            assert!(
                executor.deleted_posts(),
                "{refused_on}: an allowed reference is followed"
            );

            drop((author_client, deleter_client));
            scope.close();
            assert!(scope.drain(LIMIT).await.is_complete());
            assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
        }
    })
    .unwrap();
}

/// A reference to a table that does not exist yet applies to the collection
/// that takes its name, so it needs the permission node-wide.
#[test]
#[mantra_macros::req_test("defra.pg_compat.foreign_key_access")]
fn a_reference_to_a_table_not_yet_created_needs_the_node_permission() {
    const ALTER: &str =
        "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Ghosts(name) ON DELETE CASCADE";

    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let (author_key, author, now) = alice();
        let (other_key, other, _) = alice();
        let executor = Arc::new(PatchGate::new(&author, "node"));
        let (address, server) = real_server(&edge, &scope, executor).await;
        let audience = address.to_string();
        let token = |key| token_expiring_at(key, &audience, now + 300);
        let (mut author_client, _, _) = login(address, &author, &token(&author_key)).await;
        let (mut other_client, _, _) = login(address, &other, &token(&other_key)).await;

        let (kinds, error) = statement(&mut author_client, ALTER).await;
        assert_eq!(kinds, b"EZ");
        assert_eq!(error_fields(&error).0, "42501");
        assert_eq!(statement(&mut other_client, ALTER).await.0, b"CZ");

        drop((author_client, other_client));
        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// The Unix second now.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A signer, its DID, and the Unix second now.
fn alice() -> (identity::RawIdentity, String, u64) {
    use identity::Identity as _;
    let signer =
        identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
    let did = signer.did().unwrap().to_string();
    (signer, did, unix_now())
}

/// A session lives as long as the token it logged in with: a statement
/// made after the token's `exp` ends the session with a fatal error naming
/// the expiry, and one made before runs.
#[test]
#[mantra_macros::req_test("defra.auth.pg_session")]
fn a_session_ends_when_its_login_token_expires() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor::released());
        let (address, server) = real_server(&edge, &scope, executor).await;
        let (signer, did, now) = alice();
        let audience = address.to_string();

        let live = token_expiring_at(&signer, &audience, now + 300);
        let (kinds, _) = statement_after_login(address, &did, &live).await;
        assert_eq!(kinds, b"TCZ", "a live session runs its statement");

        // Inside the login's clock skew, so the login is accepted, but past
        // its exp, so the session has already ended.
        let expired = token_expiring_at(&signer, &audience, now - 5);
        let (kinds, error) = statement_after_login(address, &did, &expired).await;
        assert_eq!(kinds.first(), Some(&b'E'), "{kinds:?}");
        let error = String::from_utf8_lossy(&error);
        assert!(error.contains("FATAL"), "{error}");
        assert!(error.contains("auth token has expired"), "{error}");

        // Neither Describe entry point may resolve schemas after expiry.
        let sql = "SELECT u.name FROM Users u JOIN Posts p ON u.name = p.author";
        for portal in [false, true] {
            let (mut client, kinds, _) = login(address, &did, &expired).await;
            assert_eq!(kinds.first(), Some(&b'R'));
            let mut prepare = parse_message("q", sql, &[]);
            let describe = if portal {
                prepare.extend(bind_message("p", "q", &[]));
                message(b'D', b"Pp\0")
            } else {
                describe_statement("q")
            };
            // Describe the bound portal before Sync ends its transaction.
            prepare.extend(describe);
            prepare.extend(sync_message());
            send(&mut client, &prepare).await;
            let (kind, body) = timeout(LIMIT, async {
                assert_eq!(receive(&mut client).await.0, b'1');
                if portal {
                    assert_eq!(receive(&mut client).await.0, b'2');
                }
                receive(&mut client).await
            })
            .await
            .unwrap();
            assert_eq!(kind, b'E');
            let error = String::from_utf8_lossy(&body);
            assert!(error.contains("auth token has expired"), "{error}");
        }

        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// A statement admitted before its session's login token expires carries
/// the session's caller and that `exp` to the database, as an HTTP request
/// does, so the query runner refuses it at dispatch if it waited past `exp`
/// (on a collection lookup, or a busy worker) after the session check let it
/// in. An anonymous session's statement carries neither.
#[test]
#[mantra_macros::req_test("defra.auth.pg_session")]
fn a_statement_carries_its_session_expiry_to_dispatch() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor::released());
        let (address, server) = real_server(&edge, &scope, executor.clone()).await;
        let (signer, did, now) = alice();

        let token = token_expiring_at(&signer, &address.to_string(), now + 300);
        let (kinds, _) = statement_after_login(address, &did, &token).await;
        assert_eq!(kinds, b"TCZ");

        let mut anonymous = TcpStream::connect(address).await.unwrap();
        let mut body = 196_608u32.to_be_bytes().to_vec();
        body.extend_from_slice(b"user\0anonymous\0database\0test\0\0");
        let mut startup = (body.len() as u32 + 4).to_be_bytes().to_vec();
        startup.extend_from_slice(&body);
        send(&mut anonymous, &startup).await;
        timeout(LIMIT, until_ready(&mut anonymous)).await.unwrap();
        let (kinds, _) = statement(&mut anonymous, "SELECT name FROM Users").await;
        assert_eq!(kinds, b"TCZ");

        assert_eq!(
            std::iter::from_fn(|| executor.dispatched.pop()).collect::<Vec<_>>(),
            vec![(Some(did), Some(now + 300)), (None, None)]
        );

        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// A session its token's expiry ends drops the transaction it had open, as
/// a ROLLBACK would, rather than leaving it registered.
#[test]
#[mantra_macros::req_test("defra.auth.pg_session")]
fn a_session_its_token_ends_drops_its_open_transaction() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor::released());
        let (address, server) = real_server(&edge, &scope, executor.clone()).await;
        let (signer, did, now) = alice();
        let exp = now + 2;
        let token = token_expiring_at(&signer, &address.to_string(), exp);

        let (mut client, kinds, _) = login(address, &did, &token).await;
        assert_eq!(kinds.first(), Some(&b'R'), "the login is accepted");
        let (kinds, _) = statement(&mut client, "BEGIN").await;
        assert_eq!(kinds, b"CZ", "the transaction begins");
        while unix_now() < exp {
            edge.sleep(Duration::from_millis(100)).await;
        }
        let (kinds, error) = statement(&mut client, "SELECT name FROM Users").await;
        assert_eq!(kinds.first(), Some(&b'E'), "{kinds:?}");
        assert!(
            String::from_utf8_lossy(&error).contains("auth token has expired"),
            "{}",
            String::from_utf8_lossy(&error)
        );
        assert!(
            executor.abandoned.load(Ordering::SeqCst),
            "the expired session's transaction stays registered"
        );

        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// What a block registered is not published when the session's login token
/// expires with the block open: the expiry ends the session as an abandoned
/// transaction does, not as a commit.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_session_its_token_ends_publishes_nothing_it_staged() {
    const REFERENCES: &str = "SELECT tc.table_name FROM information_schema.table_constraints tc \
        JOIN information_schema.constraint_column_usage ccu \
        ON (tc.constraint_name = ccu.constraint_name) WHERE (tc.constraint_type = 'FOREIGN KEY')";

    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor::released());
        let (address, server) = real_server(&edge, &scope, executor.clone()).await;
        let (signer, did, now) = alice();
        let exp = now + 2;
        let token = token_expiring_at(&signer, &address.to_string(), exp);

        let (mut client, kinds, _) = login(address, &did, &token).await;
        assert_eq!(kinds.first(), Some(&b'R'), "the login is accepted");
        assert_eq!(statement(&mut client, "BEGIN").await.0, b"CZ");
        let alter =
            "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
        assert_eq!(statement(&mut client, alter).await.0, b"CZ");
        while unix_now() < exp {
            edge.sleep(Duration::from_millis(100)).await;
        }
        let (kinds, error) = statement(&mut client, "SELECT 1").await;
        assert_eq!(kinds.first(), Some(&b'E'), "{kinds:?}");
        assert!(
            String::from_utf8_lossy(&error).contains("auth token has expired"),
            "{}",
            String::from_utf8_lossy(&error)
        );
        assert!(executor.abandoned.load(Ordering::SeqCst));

        let mut reader = TcpStream::connect(address).await.unwrap();
        anonymous_startup(&mut reader).await;
        assert_eq!(
            statement(&mut reader, REFERENCES).await.0,
            b"TCZ",
            "a block its session's expiry ended published its reference"
        );

        drop((client, reader));
        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// An executor whose `CREATE TABLE` makes its table once the clock passes
/// `exp`: a login that ends while the table is made. The table is gone when
/// its references are checked again.
struct TablesAfterExpiry {
    edge: Edge,
    exp: u64,
    made: AtomicBool,
    committed: AtomicBool,
    discarded: AtomicBool,
}

#[async_trait]
impl QueryExecutor for TablesAfterExpiry {
    async fn execute(&self, _: QueryRequest) -> QueryResponse {
        QueryResponse::success(serde_json::json!({}))
    }

    async fn execute_in_txn(&self, request: QueryRequest, _: &TransactionHandle) -> QueryResponse {
        self.execute(request).await
    }

    async fn begin_txn(&self, _: bool) -> query::Result<TransactionHandle> {
        Ok(TransactionHandle::new("17".to_owned()))
    }

    async fn commit_txn(&self, _: &TransactionHandle) -> query::Result<()> {
        self.committed.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn discard_txn(&self, _: &TransactionHandle) -> query::Result<()> {
        self.discarded.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn abandon_txn(&self, _: &TransactionHandle) {}

    fn collections_in_txn(
        &self,
        _: defra_core::RequestContext,
        _: &TransactionHandle,
    ) -> query::Result<Arc<dyn query::CollectionProvider>> {
        Ok(Arc::new(only_users()))
    }

    async fn schema(&self) -> query::Result<String> {
        Ok(String::new())
    }

    async fn catalog_in_txn_as(
        &self,
        _: &defra_core::RequestContext,
        _: bool,
    ) -> query::Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        Ok(Vec::new())
    }

    async fn add_collection_as(
        &self,
        _: &defra_core::RequestContext,
        _: &str,
        _: schema::IfExists,
    ) -> query::Result<Vec<schema::CollectionVersion>> {
        while unix_now() < self.exp {
            self.edge.sleep(Duration::from_millis(100)).await;
        }
        self.made.store(true, Ordering::SeqCst);
        Ok(Vec::new())
    }
}

/// A login that ends while a `CREATE TABLE` makes its table ends the session
/// as an expired login, not with what became of the table, and the
/// statement's transaction is discarded.
#[test]
#[mantra_macros::req_test("defra.auth.pg_session")]
fn a_login_that_ends_while_a_table_is_made_ends_the_session() {
    let edge = edge::testing::edge();
    for sql in [
        "CREATE TABLE Posts (title TEXT, author TEXT REFERENCES Users(name) ON DELETE CASCADE)",
        "CREATE TABLE Posts (title TEXT)",
    ] {
        edge.block_on(async {
            let scope = edge.scope();
            let (signer, did, now) = alice();
            let exp = now + 2;
            let executor = Arc::new(TablesAfterExpiry {
                edge: edge.clone(),
                exp,
                made: AtomicBool::new(false),
                committed: AtomicBool::new(false),
                discarded: AtomicBool::new(false),
            });
            let (address, server) =
                server_with_schema(&edge, &scope, executor.clone(), Arc::new(only_users())).await;
            let token = token_expiring_at(&signer, &address.to_string(), exp);

            let (mut client, kinds, _) = login(address, &did, &token).await;
            assert_eq!(kinds.first(), Some(&b'R'), "the login is accepted");
            let (kinds, error) = statement(&mut client, sql).await;
            assert_eq!(kinds.first(), Some(&b'E'), "{kinds:?}");
            let error = String::from_utf8_lossy(&error);
            assert!(executor.made.load(Ordering::SeqCst), "{error}");
            assert!(error.contains("FATAL"), "{error}");
            assert!(error.contains("auth token has expired"), "{error}");
            assert!(executor.discarded.load(Ordering::SeqCst), "nothing is kept");
            assert!(
                !executor.committed.load(Ordering::SeqCst),
                "nothing is kept"
            );

            drop(client);
            scope.close();
            assert!(scope.drain(LIMIT).await.is_complete());
            assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
        })
        .unwrap();
    }
}

/// A login whose token is refused ends with the reason every surface gives
/// for it, not only that the password failed.
#[test]
#[mantra_macros::req_test("defra.auth.rejected.expired")]
fn a_refused_login_says_why() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor::released());
        let (address, server) = real_server(&edge, &scope, executor).await;
        let (signer, did, now) = alice();
        let expired = token_expiring_at(&signer, &address.to_string(), now - 600);

        let (_client, kinds, error) = login(address, &did, &expired).await;
        assert_eq!(kinds.first(), Some(&b'E'), "{kinds:?}");
        let error = String::from_utf8_lossy(&error);
        assert!(error.contains("FATAL"), "{error}");
        assert!(error.contains("28000"), "{error}");
        assert!(error.contains("auth token has expired"), "{error}");

        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.pgwire.prepared.arity")]
fn parse_rejects_oversized_parameter_before_describe() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (mut client, scope, server) = anonymous_session(&edge, Arc::new(UnusedExecutor)).await;

        for sql in ["SELECT $99999999999999", "SELECT $65536", "SELECT $0"] {
            send(
                &mut client,
                &[parse_message("", sql, &[]), sync_message()].concat(),
            )
            .await;
            let (kinds, body) = timeout(LIMIT, until_ready(&mut client))
                .await
                .expect("Sync recovers from the failed Parse");
            assert_eq!(kinds, b"EZ", "no ParseComplete for {sql}");
            let (code, message) = error_fields(&body);
            assert_eq!(code, "42P02");
            assert_eq!(message, "parameter number must be between 1 and 65535");

            // Describe must run after Sync, not while the server skips messages.
            send(
                &mut client,
                &[describe_statement(""), sync_message()].concat(),
            )
            .await;
            let (kinds, body) = timeout(LIMIT, until_ready(&mut client))
                .await
                .expect("the server answers Describe");
            assert_eq!(kinds, b"EZ", "no statement prepared for {sql}");
            assert_eq!(error_fields(&body).0, "26000");
        }

        shut_down(scope, client, server).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.pgwire.prepared.arity")]
fn describe_uses_declared_and_inferred_arity() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (mut client, scope, server) = anonymous_session(&edge, Arc::new(UnusedExecutor)).await;

        let cases: &[(&str, &str, &[u32])] = &[
            ("from_text", "SELECT $1, $2", &[25]),
            ("from_types", "SELECT $1", &[23, 25]),
            ("gap", "SELECT $2", &[]),
            ("unspecified", "SELECT $1", &[0, 25]),
            ("unknown", "SELECT $1", &[705, 25]),
        ];
        for &(name, sql, types) in cases {
            send(
                &mut client,
                &[
                    parse_message(name, sql, types),
                    describe_statement(name),
                    bind_message("", name, &[None, None]),
                    sync_message(),
                ]
                .concat(),
            )
            .await;
            let messages = timeout(LIMIT, messages_until_ready(&mut client))
                .await
                .expect("the server reaches ReadyForQuery");
            assert_eq!(messages[0].0, b'1', "Parse completes for {name}");
            assert_text_parameters(&messages, 2);
            assert_eq!(
                messages[messages.len() - 2].0,
                b'2',
                "Bind completes for {name}"
            );
        }

        shut_down(scope, client, server).await;
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.pgwire.prepared.arity")]
fn bind_requires_exact_prepared_arity() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (mut client, scope, server) = anonymous_session(&edge, Arc::new(UnusedExecutor)).await;

        send(&mut client, &parse_message("one", "SELECT $1", &[])).await;
        assert_eq!(
            timeout(LIMIT, receive(&mut client))
                .await
                .expect("the server answers the Parse")
                .0,
            b'1'
        );

        // No values for a one-slot statement.
        send(
            &mut client,
            &[bind_message("", "one", &[]), sync_message()].concat(),
        )
        .await;
        let messages = timeout(LIMIT, messages_until_ready(&mut client))
            .await
            .expect("the server reaches ReadyForQuery");
        assert_eq!(
            messages.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            b"EZ",
            "no BindComplete after a mismatch"
        );
        let (code, message) = error_fields(&messages[0].1);
        assert_eq!(code, "08P01");
        assert_eq!(
            message,
            "bind message supplies 0 parameters, but prepared statement \"one\" requires 1"
        );

        // A missing BindComplete alone does not prove the portal was never
        // installed. Describe it after Sync has cleared error recovery.
        send(
            &mut client,
            &[self::message(b'D', b"P\0"), sync_message()].concat(),
        )
        .await;
        let (kinds, body) = timeout(LIMIT, until_ready(&mut client))
            .await
            .expect("the server answers portal Describe");
        assert_eq!(kinds, b"EZ");
        assert_eq!(error_fields(&body).0, "26000");

        // Two values for a one-slot statement.
        send(
            &mut client,
            &[
                bind_message("", "one", &[Some(b"1"), Some(b"2")]),
                sync_message(),
            ]
            .concat(),
        )
        .await;
        let messages = timeout(LIMIT, messages_until_ready(&mut client))
            .await
            .expect("the server reaches ReadyForQuery");
        assert_eq!(
            messages.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            b"EZ",
            "no BindComplete after a mismatch"
        );
        let (code, message) = error_fields(&messages[0].1);
        assert_eq!(code, "08P01");
        assert_eq!(
            message,
            "bind message supplies 2 parameters, but prepared statement \"one\" requires 1"
        );

        // One explicitly null value matches.
        send(
            &mut client,
            &[bind_message("", "one", &[None]), sync_message()].concat(),
        )
        .await;
        let messages = timeout(LIMIT, messages_until_ready(&mut client))
            .await
            .expect("the server reaches ReadyForQuery");
        assert_eq!(
            messages.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            b"2Z"
        );

        shut_down(scope, client, server).await;
    })
    .unwrap();
}

/// `SELECT *` over a join reads every column the stored definitions hold, so a
/// stored column that is not a GraphQL name is refused before any request is
/// made, as one a statement names is.
#[test]
#[mantra_macros::req_test("defra.pg_compat.identifiers")]
fn a_join_wildcard_refuses_a_stored_column_that_is_not_a_graphql_name() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor::released());
        let column = |id: &str, name: &str| {
            schema::FieldDescription::new(
                id,
                name,
                schema::FieldKind::Scalar(schema::ScalarKind::String),
                schema::CType::LwwRegister,
            )
        };
        let hostile = "title } x { y";
        let collections = StaticCollectionProvider::new(vec![
            schema::CollectionVersion::new(
                "Users",
                "version",
                "collection",
                vec![column("name", "name")],
            ),
            schema::CollectionVersion::new(
                "Posts",
                "posts-version",
                "posts",
                vec![column("author", "author"), column("title", hostile)],
            ),
        ]);
        let (address, server) =
            server_with_schema(&edge, &scope, executor.clone(), Arc::new(collections)).await;
        let mut client = TcpStream::connect(address).await.unwrap();
        anonymous_startup(&mut client).await;

        for sql in [
            "SELECT * FROM Users u JOIN Posts p ON u.name = p.author",
            "SELECT p.* FROM Users u JOIN Posts p ON u.name = p.author",
        ] {
            let (kinds, first) = statement(&mut client, sql).await;
            assert_eq!(kinds, b"EZ", "{sql}");
            let (code, message) = error_fields(&first);
            assert_eq!(code, "42601", "{sql}");
            assert_eq!(
                message,
                format!("unsupported SQL: {}", schema::name_refusal(hostile)),
                "{sql}"
            );
        }
        assert!(
            executor.dispatched.pop().is_none(),
            "no request was made for the join"
        );

        // A join that names its columns is admitted: it answers, and its
        // request is made. A refusal ends `EZ` too, so the end is not enough.
        let (kinds, _) = statement(
            &mut client,
            "SELECT u.name FROM Users u JOIN Posts p ON u.name = p.author",
        )
        .await;
        assert!(
            !kinds.contains(&b'E'),
            "the join was refused: {}",
            String::from_utf8_lossy(&kinds)
        );
        assert_eq!(kinds.last(), Some(&b'Z'));
        assert!(
            kinds.contains(&b'C'),
            "no CommandComplete: {}",
            String::from_utf8_lossy(&kinds)
        );
        assert!(
            executor.dispatched.pop().is_some(),
            "no request was made for the join"
        );
        shut_down(scope, client, server).await;
    })
    .unwrap();
}

/// A `GROUP BY` key that is the label of an output column is free text, until
/// it names a stored column of an input: that column is what the request reads,
/// so it is a name like any other.
#[test]
#[mantra_macros::req_test("defra.pg_compat.identifiers")]
fn a_join_group_key_that_is_a_label_is_not_a_stored_column_that_is_not_a_graphql_name() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let executor = Arc::new(GatedExecutor::released());
        let column = |id: &str, name: &str| {
            schema::FieldDescription::new(
                id,
                name,
                schema::FieldKind::Scalar(schema::ScalarKind::String),
                schema::CType::LwwRegister,
            )
        };
        let hostile = "title } x { y";
        let collections = StaticCollectionProvider::new(vec![
            schema::CollectionVersion::new(
                "Users",
                "version",
                "collection",
                vec![column("name", "name")],
            ),
            schema::CollectionVersion::new(
                "Posts",
                "posts-version",
                "posts",
                vec![column("author", "author"), column("title", hostile)],
            ),
        ]);
        let (address, server) =
            server_with_schema(&edge, &scope, executor.clone(), Arc::new(collections)).await;
        let mut client = TcpStream::connect(address).await.unwrap();
        anonymous_startup(&mut client).await;

        let from = "FROM Users u JOIN Posts p ON u.name = p.author";
        let (kinds, first) = statement(
            &mut client,
            &format!(
                r#"SELECT u.name AS "{hostile}", COUNT(*) {from} GROUP BY u.name, "{hostile}""#
            ),
        )
        .await;
        assert_eq!(kinds, b"EZ");
        let (code, message) = error_fields(&first);
        assert_eq!(code, "42601");
        assert_eq!(
            message,
            format!("unsupported SQL: {}", schema::name_refusal(hostile))
        );
        assert!(
            executor.dispatched.pop().is_none(),
            "no request was made for the join"
        );

        // A label that is no stored column is free text and never reaches a
        // request: the statement is admitted.
        let (kinds, _) = statement(
            &mut client,
            &format!(r#"SELECT u.name AS "user name", COUNT(*) {from} GROUP BY "user name""#),
        )
        .await;
        assert!(
            !kinds.contains(&b'E'),
            "the join was refused: {}",
            String::from_utf8_lossy(&kinds)
        );
        assert!(
            executor.dispatched.pop().is_some(),
            "no request was made for the join"
        );
        shut_down(scope, client, server).await;
    })
    .unwrap();
}

/// A reference is a reference between the collections it was registered for.
/// A name that comes to mean another collection, as a dropped table's does
/// when another is created under it, is not followed: the reference was
/// allowed for the collection it meant, not for whichever has the name.
#[test]
#[mantra_macros::req_test("defra.pg_compat.foreign_key_access")]
fn a_reference_is_not_followed_into_a_collection_that_took_a_tables_name() {
    const ALTER: &str =
        "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
    const DELETE: &str = "DELETE FROM Users WHERE name = 'Ada'";

    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let (key, did, now) = alice();
        let collections = Arc::new(Rebinding::new(
            tables_with_posts("posts"),
            tables_with_posts("posts-again"),
        ));
        let executor = Arc::new(PatchGate::new(&did, "none").with_snapshot(collections.clone()));
        let (address, server) =
            server_with_schema(&edge, &scope, executor.clone(), collections.clone()).await;
        let token = token_expiring_at(&key, &address.to_string(), now + 300);
        let (mut client, _, _) = login(address, &did, &token).await;

        assert_eq!(statement(&mut client, ALTER).await.0, b"CZ");
        assert_eq!(statement(&mut client, DELETE).await.0, b"CZ");
        assert!(executor.deleted_posts(), "the reference is followed");

        collections.rebind();
        assert_eq!(statement(&mut client, DELETE).await.0, b"CZ");
        assert!(
            !executor.deleted_posts(),
            "the reference was followed into a collection it was not registered for"
        );

        drop(client);
        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// A reference is registered on the permission the caller holds when it is
/// registered, not when the statement began: the permission on either table of
/// it, withdrawn while the table it belongs to was made, registers nothing.
#[test]
#[mantra_macros::req_test("defra.pg_compat.foreign_key_access")]
fn a_reference_is_checked_again_after_the_table_it_belongs_to_is_made() {
    const CREATE: &str =
        "CREATE TABLE Posts (title TEXT, author TEXT REFERENCES Users(name) ON DELETE CASCADE)";
    const DELETE: &str = "DELETE FROM Users WHERE name = 'Ada'";

    let edge = edge::testing::edge();
    edge.block_on(async {
        // The table the statement makes, and the one it points to.
        for withdrawn_on in ["posts-made", "collection"] {
            let scope = edge.scope();
            let (key, did, now) = alice();
            let collections = Arc::new(Rebinding::new(
                only_users(),
                tables_with_posts("posts-made"),
            ));
            let made = collections.clone();
            let executor = Arc::new(
                PatchGate::new(&did, "none")
                    .withdrawing(withdrawn_on)
                    .with_snapshot(collections.clone())
                    .on_add(move |gate| {
                        made.rebind();
                        gate.withdrawn.store(true, Ordering::SeqCst);
                    }),
            );
            let (address, server) =
                server_with_schema(&edge, &scope, executor.clone(), collections).await;
            let token = token_expiring_at(&key, &address.to_string(), now + 300);
            let (mut client, _, _) = login(address, &did, &token).await;

            let (kinds, error) = statement(&mut client, CREATE).await;
            assert_eq!(kinds, b"EZ", "{withdrawn_on}");
            assert_eq!(error_fields(&error).0, "42501", "{withdrawn_on}");

            assert_eq!(statement(&mut client, DELETE).await.0, b"CZ");
            assert!(
                !executor.deleted_posts(),
                "{withdrawn_on}: a reference whose permission was withdrawn was registered"
            );

            drop(client);
            scope.close();
            assert!(scope.drain(LIMIT).await.is_complete());
            assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
        }
    })
    .unwrap();
}

/// A reference that is not `ON DELETE CASCADE` is checked as any is, and no
/// delete follows it: it removes nothing, whoever deletes.
#[test]
#[mantra_macros::req_test("defra.pg_compat.foreign_key_access")]
fn a_reference_without_cascade_is_checked_and_never_followed() {
    const ALTER: &str = "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name)";
    const DELETE: &str = "DELETE FROM Users WHERE name = 'Ada'";

    let edge = edge::testing::edge();
    edge.block_on(async {
        for (refused_on, code) in [("collection", Some("42501")), ("none", None)] {
            let scope = edge.scope();
            let (key, did, now) = alice();
            let executor = Arc::new(PatchGate::new(&did, refused_on));
            let (address, server) =
                server_with_schema(&edge, &scope, executor.clone(), Arc::new(users_schema())).await;
            let token = token_expiring_at(&key, &address.to_string(), now + 300);
            let (mut client, _, _) = login(address, &did, &token).await;

            let (kinds, error) = statement(&mut client, ALTER).await;
            match code {
                Some(code) => {
                    assert_eq!(kinds, b"EZ", "{refused_on}");
                    assert_eq!(error_fields(&error).0, code);
                }
                None => assert_eq!(kinds, b"CZ", "{refused_on}"),
            }
            assert_eq!(statement(&mut client, DELETE).await.0, b"CZ");
            assert!(
                !executor.deleted_posts(),
                "{refused_on}: a reference without cascade was followed"
            );

            drop(client);
            scope.close();
            assert!(scope.drain(LIMIT).await.is_complete());
            assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
        }
    })
    .unwrap();
}

/// A cascade resolves the tables of its references as the transaction it runs
/// in sees them, not as the node does now: a table that has since come to mean
/// another collection outside the transaction is not the one it deletes from.
#[test]
#[mantra_macros::req_test("defra.pg_compat.foreign_key_access")]
fn a_cascade_resolves_its_tables_in_the_snapshot_of_its_transaction() {
    const ALTER: &str =
        "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
    const DELETE: &str = "DELETE FROM Users WHERE name = 'Ada'";

    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let (key, did, now) = alice();
        // `Posts` is `posts-again` when the reference is registered, and
        // `posts` in the snapshot the transaction of the delete began with.
        let snapshot = Arc::new(Rebinding::new(
            tables_with_posts("posts-again"),
            tables_with_posts("posts-again"),
        ));
        let executor = Arc::new(PatchGate::new(&did, "none").with_snapshot(snapshot.clone()));
        let (address, server) = server_with_schema(
            &edge,
            &scope,
            executor.clone(),
            Arc::new(tables_with_posts("posts-again")),
        )
        .await;
        let token = token_expiring_at(&key, &address.to_string(), now + 300);
        let (mut client, _, _) = login(address, &did, &token).await;

        assert_eq!(statement(&mut client, ALTER).await.0, b"CZ");
        snapshot.settle();
        assert_eq!(statement(&mut client, DELETE).await.0, b"CZ");
        assert!(
            !executor.deleted_posts(),
            "the reference was followed into the collection the node has now"
        );

        drop(client);
        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// The table a `CREATE TABLE` made is authorized as the collection it binds,
/// and a reference of a table that is gone is not stored with that side
/// unbound, which would apply it to whichever collection takes the name. A
/// table that is gone is none to every caller, one without node-wide
/// permission included.
#[test]
#[mantra_macros::req_test("defra.pg_compat.foreign_key_access")]
fn a_reference_of_the_table_a_create_table_made_binds_the_collection_it_is_now() {
    const CREATE: &str =
        "CREATE TABLE Posts (title TEXT, author TEXT REFERENCES Users(name) ON DELETE CASCADE)";
    const DELETE: &str = "DELETE FROM Users WHERE name = 'Ada'";

    let edge = edge::testing::edge();
    edge.block_on(async {
        // The collections after the statement, what the caller may not patch,
        // the code of the refusal, and whether a collection has the name of
        // the table again by the time a table is deleted from.
        for (after, refused_on, code, named_again) in [
            // The table is gone: no collection has its name.
            (only_users(), "node", "42P01", true),
            (only_users(), "none", "42P01", true),
            // Another collection has taken its name, one the caller may not patch.
            (
                tables_with_posts("posts-again"),
                "posts-again",
                "42501",
                false,
            ),
        ] {
            let scope = edge.scope();
            let (key, did, now) = alice();
            let collections = Arc::new(Rebinding::new(only_users(), after));
            let made = collections.clone();
            let executor = Arc::new(
                PatchGate::new(&did, refused_on)
                    .with_snapshot(collections.clone())
                    .on_add(move |_| made.rebind()),
            );
            let (address, server) =
                server_with_schema(&edge, &scope, executor.clone(), collections.clone()).await;
            let token = token_expiring_at(&key, &address.to_string(), now + 300);
            let (mut client, _, _) = login(address, &did, &token).await;

            let (kinds, error) = statement(&mut client, CREATE).await;
            assert_eq!(kinds, b"EZ", "{refused_on}: {code}");
            assert_eq!(error_fields(&error).0, code, "{refused_on}");

            if named_again {
                collections.settle();
            }
            assert_eq!(statement(&mut client, DELETE).await.0, b"CZ");
            assert!(
                !executor.deleted_posts(),
                "{refused_on}: {code}: a reference that was refused was registered"
            );

            drop(client);
            scope.close();
            assert!(scope.drain(LIMIT).await.is_complete());
            assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
        }
    })
    .unwrap();
}

/// What a schema change finds in the node.
#[derive(Clone, Copy, PartialEq)]
enum Finds {
    /// An index whose build failed, as a row the caller cannot read makes it.
    FailedBuild,
    /// Rows the caller cannot read, which keep the table from being deleted.
    HiddenRows,
    /// A purge that the node refuses.
    RefusedPurge,
    /// A purge that conflicts with another transaction.
    ConflictedPurge,
    /// Rows the caller reads, which the node deletes the table of only once
    /// they are purged.
    ReadableRows,
    /// A table another collection still refers to, which the node refuses
    /// to delete.
    Referenced,
    /// A node that fails to delete a table for a reason of its own.
    BrokenDelete,
    /// An index of the table whose build failed before the statement.
    FailedBefore,
    /// A table the statement finds free whose name another session has
    /// committed since, and a node that refuses to make a table.
    TakenMeanwhile,
}

/// An executor of one table, `Data`, with the column `k`, that finds what it is told.
struct SchemaNode {
    finds: Finds,
    made: AtomicBool,
    purged: AtomicBool,
    dropped: SegQueue<String>,
}

impl SchemaNode {
    fn new(finds: Finds) -> Self {
        Self {
            finds,
            made: AtomicBool::new(false),
            purged: AtomicBool::new(false),
            dropped: SegQueue::new(),
        }
    }

    fn data() -> schema::CollectionVersion {
        schema::CollectionVersion::new(
            "Data",
            "data-version",
            "data",
            vec![schema::FieldDescription::new(
                "data-k",
                "k",
                schema::FieldKind::Scalar(schema::ScalarKind::String),
                schema::CType::LwwRegister,
            )],
        )
    }

    fn answer(&self, request: &QueryRequest) -> QueryResponse {
        match (self.finds, request.query.contains("showDeleted")) {
            (Finds::RefusedPurge | Finds::ConflictedPurge, true) => QueryResponse::success(
                serde_json::json!({"Data": [{"_docID": "bae-c94acbfa-dd53-40d0-97f3-29ce16c333fc"}]}),
            ),
            (Finds::ReadableRows, true) if !self.purged.load(Ordering::SeqCst) => {
                QueryResponse::success(
                    serde_json::json!({"Data": [{"_docID": "bae-c94acbfa-dd53-40d0-97f3-29ce16c333fc"}]}),
                )
            }
            _ => QueryResponse::success(serde_json::json!({"Data": []})),
        }
    }
}

#[async_trait]
impl QueryExecutor for SchemaNode {
    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        self.answer(&request)
    }

    async fn execute_in_txn(&self, request: QueryRequest, _: &TransactionHandle) -> QueryResponse {
        self.answer(&request)
    }

    async fn begin_txn(&self, _: bool) -> query::Result<TransactionHandle> {
        Ok(TransactionHandle::new("17".to_owned()))
    }

    async fn commit_txn(&self, _: &TransactionHandle) -> query::Result<()> {
        Ok(())
    }

    async fn discard_txn(&self, _: &TransactionHandle) -> query::Result<()> {
        Ok(())
    }

    fn abandon_txn(&self, _: &TransactionHandle) {}

    fn collections_in_txn(
        &self,
        _: defra_core::RequestContext,
        _: &TransactionHandle,
    ) -> query::Result<Arc<dyn query::CollectionProvider>> {
        Ok(Arc::new(StaticCollectionProvider::new(vec![Self::data()])))
    }

    async fn schema(&self) -> query::Result<String> {
        Ok(String::new())
    }

    async fn catalog_in_txn_as(
        &self,
        _: &defra_core::RequestContext,
        _: bool,
    ) -> query::Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        let mut table = Self::data();
        let mut executions = rapidhash::RapidHashMap::default();
        if self.made.load(Ordering::SeqCst) || self.finds == Finds::FailedBefore {
            table.indexes.push(schema::IndexDescription {
                name: "data_k_idx".to_owned(),
                id: 1,
                fields: vec![schema::IndexedFieldDescription {
                    name: "k".to_owned(),
                    descending: false,
                }],
                unique: true,
                kind: Some(schema::IndexKind::Ordered(
                    schema::OrderedIndexDescription { unique: true },
                )),
                auto_generated: false,
            });
            executions.insert(
                1,
                defra_core::ActionExecution {
                    collection_id: "data".to_owned(),
                    action: defra_core::Action::BACKFILL_INDEX,
                    subject: "data_k_idx".to_owned(),
                    status: defra_core::ActionStatus::ERRORED,
                    reason: "key (k)=(a) is duplicated".to_owned(),
                    pending: None,
                },
            );
        }
        if self.finds == Finds::TakenMeanwhile {
            // Free when the statement looks, taken once the node has refused.
            return Ok(match self.made.load(Ordering::SeqCst) {
                true => vec![(Self::data(), rapidhash::RapidHashMap::default())],
                false => Vec::new(),
            });
        }
        Ok(vec![(table, executions)])
    }

    async fn add_collection_as(
        &self,
        _: &defra_core::RequestContext,
        _: &str,
        _: schema::IfExists,
    ) -> query::Result<Vec<schema::CollectionVersion>> {
        self.made.store(true, Ordering::SeqCst);
        Err(query::QueryError::access_refused(
            "not authorized to perform operation. Permission: create-collection",
        ))
    }

    async fn create_index_in_txn_as(
        &self,
        _: &defra_core::RequestContext,
        _: &str,
        _: Option<&str>,
        _: Vec<schema::IndexedFieldDescription>,
        _: schema::IndexKind,
    ) -> query::Result<schema::IndexDescription> {
        self.made.store(true, Ordering::SeqCst);
        Ok(schema::IndexDescription {
            name: "data_k_idx".to_owned(),
            id: 1,
            fields: Vec::new(),
            unique: true,
            kind: None,
            auto_generated: false,
        })
    }

    /// A caller without `delete-index` cannot drop an index, as it can
    /// create one.
    async fn drop_index_in_txn_as(
        &self,
        _: &defra_core::RequestContext,
        _: &str,
        _: &str,
    ) -> query::Result<()> {
        Err(query::QueryError::access_refused(
            "not authorized to perform operation. Permission: delete-index",
        ))
    }

    async fn drop_failed_index_in_txn_as(
        &self,
        _: &defra_core::RequestContext,
        _: &str,
        name: &str,
    ) -> query::Result<()> {
        self.made.store(false, Ordering::SeqCst);
        self.dropped.push(name.to_owned());
        Ok(())
    }

    async fn purge_by_doc_ids_as(
        &self,
        _: &defra_core::RequestContext,
        _: &str,
        _: &[document::DocID],
    ) -> query::Result<usize> {
        match self.finds {
            Finds::RefusedPurge => Err(query::QueryError::access_refused(
                "not authorized to perform operation. Permission: delete-document",
            )),
            Finds::ReadableRows => {
                self.purged.store(true, Ordering::SeqCst);
                Ok(1)
            }
            _ => Err(query::QueryError::transaction_conflict("purge conflicted")),
        }
    }

    async fn delete_collections_as(
        &self,
        _: &defra_core::RequestContext,
        _: Vec<String>,
        _: bool,
    ) -> query::Result<()> {
        let words = "invalid patch: cannot delete a collection that has documents, first delete the documents and then delete the version";
        match self.finds {
            Finds::ReadableRows if self.purged.load(Ordering::SeqCst) => Ok(()),
            Finds::Referenced => Err(query::TransactionError::Referenced(
                "invalid patch: cannot remove a collection while another field references it"
                    .into(),
            )
            .into()),
            Finds::BrokenDelete => {
                Err(query::TransactionError::operation("the store is unavailable").into())
            }
            _ => Err(query::TransactionError::NotEmpty(words.into()).into()),
        }
    }
}

/// Run `statements` against a node that finds `finds`, and answer each one's
/// code and message, with the node.
async fn schema_node(
    edge: &Edge,
    finds: Finds,
    statements: &[&str],
) -> (Vec<(String, String)>, Arc<SchemaNode>) {
    let scope = edge.scope();
    let node = Arc::new(SchemaNode::new(finds));
    let (address, server) = server_with_schema(
        edge,
        &scope,
        node.clone(),
        Arc::new(StaticCollectionProvider::new(vec![SchemaNode::data()])),
    )
    .await;
    let mut client = TcpStream::connect(address).await.unwrap();
    anonymous_startup(&mut client).await;
    let mut answers = Vec::new();
    for sql in statements {
        let (kinds, body) = statement(&mut client, sql).await;
        answers.push(match kinds.first() {
            Some(b'E') => error_fields(&body),
            _ => (String::new(), String::new()),
        });
    }
    drop(client);
    scope.close();
    assert!(scope.drain(LIMIT).await.is_complete());
    assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    (answers, node)
}

/// A unique index the build could not fill is dropped and the statement is
/// refused, as one that enforces nothing would be a silent failure.
#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_unique_index_the_build_cannot_fill_is_dropped_and_refused() {
    let edge = edge::testing::edge();
    let (answers, node) = edge
        .block_on(schema_node(
            &edge,
            Finds::FailedBuild,
            &["CREATE UNIQUE INDEX data_k_idx ON Data (k)"],
        ))
        .unwrap();
    assert_eq!(answers[0].0, "23505");
    assert_eq!(
        answers[0].1,
        "could not create unique index \"data_k_idx\": key (k)=(a) is duplicated"
    );
    assert_eq!(node.dropped.pop().as_deref(), Some("data_k_idx"));
}

/// Rows the caller cannot read are no reason to say how many there are.
#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_table_holding_rows_the_caller_cannot_read_is_refused_without_a_count() {
    let edge = edge::testing::edge();
    let (answers, _) = edge
        .block_on(schema_node(&edge, Finds::HiddenRows, &["DROP TABLE Data"]))
        .unwrap();
    assert_eq!(answers[0].0, "42501");
    assert_eq!(
        answers[0].1,
        "permission denied: the table holds rows the caller may not remove"
    );
}

/// A purge that is refused or conflicts keeps its kind, not a generic failure.
#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_purge_that_is_refused_or_conflicts_keeps_its_code() {
    let edge = edge::testing::edge();
    for (finds, code) in [
        (Finds::RefusedPurge, "42501"),
        (Finds::ConflictedPurge, "40001"),
    ] {
        let (answers, _) = edge
            .block_on(schema_node(&edge, finds, &["DROP TABLE Data"]))
            .unwrap();
        assert_eq!(answers[0].0, code);
    }
}

/// A table the caller reads the rows of is emptied before it is deleted: the
/// node refuses to delete one that still holds them.
#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_table_is_emptied_before_it_is_deleted() {
    let edge = edge::testing::edge();
    let (answers, _) = edge
        .block_on(schema_node(
            &edge,
            Finds::ReadableRows,
            &["DROP TABLE Data"],
        ))
        .unwrap();
    assert_eq!(answers[0].0, "", "{}", answers[0].1);
}

/// A table another collection still names is `2BP01`, or `0A000` with
/// `CASCADE`, wherever the node finds the reference; any other failure to
/// delete keeps its message and is no refusal of permission.
#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_refused_delete_is_told_by_its_kind() {
    let edge = edge::testing::edge();
    let (answers, _) = edge
        .block_on(schema_node(
            &edge,
            Finds::Referenced,
            &["DROP TABLE Data", "DROP TABLE Data CASCADE"],
        ))
        .unwrap();
    assert_eq!(answers[0].0, "2BP01");
    assert_eq!(answers[1].0, "0A000");
    let (answers, _) = edge
        .block_on(schema_node(
            &edge,
            Finds::BrokenDelete,
            &["DROP TABLE Data"],
        ))
        .unwrap();
    assert_ne!(answers[0].0, "42501");
    assert!(
        answers[0].1.contains("the store is unavailable"),
        "{}",
        answers[0].1
    );
}

/// An index that failed before a statement is left alone by one that makes
/// none: it is neither dropped nor refused.
#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn an_index_that_failed_before_is_not_the_statements_to_drop() {
    let edge = edge::testing::edge();
    let (answers, node) = edge
        .block_on(schema_node(
            &edge,
            Finds::FailedBefore,
            &[
                "CREATE UNIQUE INDEX IF NOT EXISTS data_k_idx ON Data (k)",
                "ALTER TABLE Data ADD COLUMN IF NOT EXISTS k TEXT UNIQUE",
            ],
        ))
        .unwrap();
    assert_eq!(answers[0].0, "", "{}", answers[0].1);
    assert_eq!(answers[1].0, "", "{}", answers[1].1);
    assert!(node.dropped.pop().is_none());
}

/// A table that fails to be made for a reason of its own is told by that
/// reason, though a table of the name has been committed since: nothing is read
/// outside the transaction to say it lost a race.
#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_refused_create_table_keeps_its_code_when_the_name_has_been_taken() {
    let edge = edge::testing::edge();
    let (answers, _) = edge
        .block_on(schema_node(
            &edge,
            Finds::TakenMeanwhile,
            &["CREATE TABLE Data (a INT)"],
        ))
        .unwrap();
    assert_eq!(answers[0].0, "42501", "{}", answers[0].1);
}

/// An executor that commits as the database does: once the commit is durable
/// it runs the commit hooks in the order they were registered, and a statement
/// run in the transaction registers a hook of its own that waits for
/// `release`, as one that settles an access-control registration does.
/// `reached` is set when that hook starts, which is after the commit is
/// durable and before the hooks after it have run; a commit no statement
/// registered a hook on waits the same way before it returns.
struct HooksInOrder {
    hooks: SegQueue<storage::corekv::OnCommit>,
    reached: Arc<Event>,
    release: Arc<Event>,
}

#[async_trait]
impl QueryExecutor for HooksInOrder {
    async fn execute(&self, _request: QueryRequest) -> QueryResponse {
        QueryResponse::success(serde_json::json!({"Users": []}))
    }

    async fn begin_txn(&self, _readonly: bool) -> query::Result<TransactionHandle> {
        Ok(TransactionHandle::new("17".to_owned()))
    }

    async fn on_abort_in_txn(
        &self,
        _context: &defra_core::RequestContext,
        _handle: &TransactionHandle,
        _callback: storage::corekv::OnAbort,
    ) -> query::Result<()> {
        Ok(())
    }

    async fn on_commit_in_txn(
        &self,
        _context: &defra_core::RequestContext,
        _handle: &TransactionHandle,
        callback: storage::corekv::OnCommit,
    ) -> query::Result<()> {
        self.hooks.push(callback);
        Ok(())
    }

    async fn commit_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        while let Some(hook) = self.hooks.pop() {
            match hook {
                storage::corekv::OnCommit::OrderedAsync(hook) => hook().await.unwrap(),
                _ => unreachable!("only asynchronous hooks are registered"),
            }
        }
        self.reached.set();
        self.release.wait().await;
        Ok(())
    }

    async fn execute_in_txn(
        &self,
        request: QueryRequest,
        _handle: &TransactionHandle,
    ) -> QueryResponse {
        let (reached, release) = (self.reached.clone(), self.release.clone());
        self.hooks
            .push(storage::corekv::OnCommit::OrderedAsync(Box::new(
                move || {
                    Box::pin(async move {
                        reached.set();
                        release.wait().await;
                        Ok(())
                    })
                },
            )));
        self.execute(request).await
    }

    async fn discard_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        Ok(())
    }

    fn abandon_txn(&self, _handle: &TransactionHandle) {}

    async fn catalog_in_txn_as(
        &self,
        _context: &defra_core::RequestContext,
        _validated: bool,
    ) -> query::Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        catalog_of(&users_schema()).await
    }

    fn collections_in_txn(
        &self,
        _context: defra_core::RequestContext,
        _handle: &TransactionHandle,
    ) -> query::Result<Arc<dyn query::CollectionProvider>> {
        Ok(Arc::new(users_schema()))
    }

    async fn schema(&self) -> query::Result<String> {
        Ok(String::new())
    }
}

/// What a commit registered is public as the first thing it does once it is
/// durable, ahead of the hooks a block's statements registered: a session that
/// reads while one of those hooks is still running finds the reference the
/// committed rows came with. `explicit` is the commit of a `BEGIN` block,
/// otherwise the statement's own.
fn a_commit_window_shows_the_references_of_what_it_committed(explicit: bool) {
    const REFERENCES: &str = "SELECT tc.table_name FROM information_schema.table_constraints tc \
        JOIN information_schema.constraint_column_usage ccu \
        ON (tc.constraint_name = ccu.constraint_name) WHERE (tc.constraint_type = 'FOREIGN KEY')";
    const ALTER: &str =
        "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";

    let edge = edge::testing::edge();
    edge.block_on(async {
        let scope = edge.scope();
        let (reached, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
        let executor = Arc::new(HooksInOrder {
            hooks: SegQueue::new(),
            reached: reached.clone(),
            release: release.clone(),
        });
        let (address, server) =
            server_with_schema(&edge, &scope, executor, Arc::new(users_schema())).await;
        let mut writer = TcpStream::connect(address).await.unwrap();
        anonymous_startup(&mut writer).await;
        let mut reader = TcpStream::connect(address).await.unwrap();
        anonymous_startup(&mut reader).await;

        if explicit {
            assert_eq!(statement(&mut writer, "BEGIN").await.0, b"CZ");
            assert_eq!(
                statement(&mut writer, "SELECT name FROM Users").await.0,
                b"TCZ"
            );
            let (kinds, error) = statement(&mut writer, ALTER).await;
            assert_eq!(kinds, b"CZ", "{}", String::from_utf8_lossy(&error));
            assert_eq!(
                statement(&mut reader, REFERENCES).await.0,
                b"TCZ",
                "nothing is public before the commit"
            );
            send(&mut writer, &message(b'Q', b"COMMIT\0")).await;
        } else {
            send(&mut writer, &message(b'Q', format!("{ALTER}\0").as_bytes())).await;
        }
        timeout(LIMIT, reached.wait())
            .await
            .expect("the commit is durable and runs the statement's hook");
        assert_eq!(
            statement(&mut reader, REFERENCES).await.0,
            b"TDCZ",
            "the reference is public before the hooks the statements registered have run"
        );
        release.set();
        assert_eq!(
            timeout(LIMIT, until_ready(&mut writer)).await.unwrap().0,
            b"CZ"
        );

        drop((writer, reader));
        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, server).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

/// What a block registered is public before the hooks its statements
/// registered have run.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_commit_publishes_what_its_block_registered_when_it_is_durable() {
    a_commit_window_shows_the_references_of_what_it_committed(true);
}

/// What a statement outside a block registered is public the same way: it is
/// a hook of the statement's own commit, not a step after it.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_statement_publishes_what_it_registered_when_its_commit_is_durable() {
    a_commit_window_shows_the_references_of_what_it_committed(false);
}

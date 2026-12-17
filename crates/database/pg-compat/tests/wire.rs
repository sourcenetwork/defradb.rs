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
use pgwire::api::{ClientInfo, ClientPortalStore, PgWireServerHandlers};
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

fn anonymous_startup() -> Vec<u8> {
    let mut body = 196_608u32.to_be_bytes().to_vec();
    body.extend_from_slice(b"user\0anonymous\0database\0test\0\0");
    let mut bytes = (body.len() as u32 + 4).to_be_bytes().to_vec();
    bytes.extend_from_slice(&body);
    bytes
}

/// The next backend message, with its length checked before its body is read.
async fn next_message<S>(client: &mut S) -> (u8, Vec<u8>)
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
        let (kind, body) = next_message(client).await;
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

#[test]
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
            None,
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
        start_up_with(&mut upgraded, &anonymous_startup()).await;
        drop(upgraded);

        let plain = TcpStream::connect(address).await.unwrap();
        let mut direct = TlsConnector::from(Arc::new(client_config))
            .connect(
                ServerName::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                plain,
            )
            .await
            .unwrap();
        start_up_with(&mut direct, &anonymous_startup()).await;
        drop(direct);

        scope.close();
        assert!(scope.drain(LIMIT).await.is_complete());
        assert!(matches!(timeout(LIMIT, task).await, Ok(Ok(Ok(())))));
    })
    .unwrap();
}

#[test]
fn require_tls_refuses_a_plaintext_startup() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (acceptor, _client_config, _certificate) = tls_pair();
        let (mut client, server) =
            connection_with_tls(&edge, Defaults, Some(TlsAcceptor::from(acceptor)), true).await;

        send(&mut client, &startup()).await;
        let (kind, body) = next_message(&mut client).await;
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
/// it at dispatch. Only the cascade conflict case sets `cascade_step`:
/// one begin, discovery, parent delete, child delete and a refused commit.
struct GatedExecutor {
    started: Arc<Event>,
    release: Arc<Event>,
    abandoned: AtomicBool,
    cascade_step: Option<AtomicUsize>,
    dispatched: SegQueue<(Option<String>, Option<u64>)>,
}

impl GatedExecutor {
    fn new(started: Arc<Event>, release: Arc<Event>) -> Self {
        Self {
            started,
            release,
            abandoned: AtomicBool::new(false),
            cascade_step: None,
            dispatched: SegQueue::new(),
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
        assert!(
            self.cascade_step.is_none(),
            "cascade escaped its transaction"
        );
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
        if let Some(step) = &self.cascade_step {
            assert_eq!(handle.as_str(), "txn");
            let data = match step.fetch_add(1, Ordering::SeqCst) {
                1 => {
                    assert!(request.query.contains("Users(filter: $filter) { name }"));
                    assert_eq!(
                        request.variables,
                        Some(serde_json::json!({"filter": {"city": {"_eq": "O'York"}}}))
                    );
                    serde_json::json!({"Users": [{"name": "A\"da\\B"}]})
                }
                2 => {
                    assert!(request.query.contains("delete_Users(filter: $filter)"));
                    assert_eq!(
                        request.variables,
                        Some(serde_json::json!({"filter": {"city": {"_eq": "O'York"}}}))
                    );
                    serde_json::json!({"delete_Users": [{"_docID": "parent"}]})
                }
                3 => {
                    assert!(request.query.contains("delete_Posts(filter: $filter)"));
                    assert_eq!(
                        request.variables,
                        Some(serde_json::json!({"filter": {"author": {"_eq": "A\"da\\B"}}}))
                    );
                    serde_json::json!({"delete_Posts": [{"_docID": "child"}]})
                }
                _ => panic!("unexpected cascade request: {}", request.query),
            };
            return QueryResponse::success(data);
        }
        self.execute(request).await
    }

    async fn begin_txn(&self, _readonly: bool) -> query::Result<TransactionHandle> {
        if let Some(step) = &self.cascade_step {
            assert_eq!(step.fetch_add(1, Ordering::SeqCst), 0, "cascade retried");
        }
        Ok(TransactionHandle::new("txn".to_owned()))
    }

    async fn commit_txn(&self, handle: &TransactionHandle) -> query::Result<()> {
        assert_eq!(handle.as_str(), "txn");
        let step = self.cascade_step.as_ref().expect("unexpected commit");
        assert_eq!(step.fetch_add(1, Ordering::SeqCst), 4);
        Err(query::TransactionError::conflict("concurrent parent write").into())
    }

    async fn discard_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
        unreachable!("no test rolls back")
    }

    fn abandon_txn(&self, handle: &TransactionHandle) {
        assert_eq!(handle.as_str(), "txn");
        self.abandoned.store(true, Ordering::SeqCst);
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
            None,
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
        // The real server treats a non-anonymous username as a DID and
        // requests a JWT; use its anonymous startup path here.
        let mut startup_body = 196_608u32.to_be_bytes().to_vec();
        startup_body.extend_from_slice(b"user\0anonymous\0database\0test\0\0");
        let mut startup = (startup_body.len() as u32 + 4).to_be_bytes().to_vec();
        startup.extend_from_slice(&startup_body);
        send(&mut client, &startup).await;
        timeout(LIMIT, until_ready(&mut client))
            .await
            .expect("the server completes startup");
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
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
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
        None,
        scope.edge().clone(),
    );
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

/// Runs `sql` on `client`: the kinds of the messages answering it and the
/// body of the first.
async fn statement(client: &mut TcpStream, sql: &str) -> (Vec<u8>, Vec<u8>) {
    send(client, &message(b'Q', format!("{sql}\0").as_bytes())).await;
    timeout(LIMIT, until_ready(client)).await.unwrap()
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
            cascade_step: Some(AtomicUsize::new(0)),
            ..GatedExecutor::released()
        });
        let (address, server) = real_server(&edge, &scope, executor.clone()).await;
        let (signer, did, now) = alice();
        let token = token_expiring_at(&signer, &address.to_string(), now + 300);
        let (mut client, _, _) = login(address, &did, &token).await;
        let alter =
            "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
        assert_eq!(statement(&mut client, alter).await.0, b"CZ");
        let (tags, error) =
            statement(&mut client, "DELETE FROM Users WHERE city = 'O''York'").await;
        assert_eq!(tags, b"EZ");
        let mut fields = error.split(|b| *b == 0);
        assert!(fields.clone().any(|field| field == b"CXX000"));
        assert!(fields.clone().any(|field| field == b"SERROR"));
        assert!(fields.any(|field| field == b"Mtransaction conflict: concurrent parent write"));
        assert_eq!(
            executor
                .cascade_step
                .as_ref()
                .unwrap()
                .load(Ordering::SeqCst),
            5
        );
        assert!(executor.abandoned.load(Ordering::SeqCst));
        drop(client);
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
            timeout(LIMIT, next_message(&mut client))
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

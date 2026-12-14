//! The Postgres wire loop on a nuclei socket, driven with raw protocol
//! bytes against pgwire's no-op handlers: an empty query answers without
//! a handler, any other query fails with a fatal error. A connection whose
//! edge stops accepting finishes the message in progress, an idle one
//! closes at once.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use edge::{Edge, Task};
use futures::Sink;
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
async fn start_up(client: &mut TcpStream) {
    send(client, &startup()).await;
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

/// The types of the backend messages up to and including ReadyForQuery,
/// and the body of the first.
async fn until_ready(client: &mut TcpStream) -> (Vec<u8>, Vec<u8>) {
    let (mut kinds, mut first) = (Vec::new(), None);
    loop {
        let mut header = [0u8; 5];
        client.read_exact(&mut header).await.unwrap();
        let length = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
        let mut body = vec![0u8; length - 4];
        client.read_exact(&mut body).await.unwrap();
        first.get_or_insert(body);
        kinds.push(header[0]);
        if header[0] == b'Z' {
            return (kinds, first.unwrap_or_default());
        }
    }
}

async fn send(client: &mut TcpStream, bytes: &[u8]) {
    client.write_all(bytes).await.unwrap();
    client.flush().await.unwrap();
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
                    assert!(request.query.contains("Users { name }"));
                    serde_json::json!({"Users": [{"name": "Ada"}]})
                }
                2 => {
                    assert!(request.query.contains("delete_Users"));
                    serde_json::json!({"delete_Users": [{"_docID": "parent"}]})
                }
                3 => {
                    assert!(request.query.contains("delete_Posts"));
                    assert!(request.query.contains("author: {_eq: \"Ada\"}"));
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
#[mantra_macros::req_test("defra.pg_compat.cascade.walk")]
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
        let (tags, error) = statement(&mut client, "DELETE FROM Users").await;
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

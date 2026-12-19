use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use integration_test::test_case::State;
use nuclei::io::{AsyncReadExt, AsyncWriteExt};
use nuclei::net::TcpStream;
use nuclei::time::timeout;
use serde::Serialize;
use testo::prelude::*;

mod abort;
mod cascade;
mod catalog;
mod conflict_target;
mod join_width;
mod prepared;
mod regclass;

const LIMIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Serialize)]
enum Having {
    ExactEquality,
    AggregateBinding,
    CompoundPredicates,
}

impl Action for Having {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(check_having(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.having.exact_equality")]
fn having_tiny_average_is_not_zero() {
    run_having(Having::ExactEquality);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.having.aggregate_binding")]
fn having_binds_and_refuses_aggregates_over_pg() {
    run_having(Having::AggregateBinding);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.having.compound_predicates")]
fn having_preserves_boolean_precedence_over_pg() {
    run_having(Having::CompoundPredicates);
}

fn run_having(action: Having) {
    testo::action::execute::<State, Having, Having>(
        State::default(),
        &[ActionInstance::Sync(action)],
    );
}

trait Session {
    type Output;
    const SCHEMA: Option<&'static str> = None;
    async fn exchange(self, client: TcpStream) -> Result<Self::Output, WireError>;
}

async fn run_session<S>(edge: edge::Edge, session: S) -> S::Output
where
    S: Session,
{
    let http_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    run_session_on(edge, session, http_listener).await
}

async fn run_session_on<S>(edge: edge::Edge, session: S, http_listener: TcpListener) -> S::Output
where
    S: Session,
{
    let root = tempfile::tempdir().unwrap();
    let mut config = cli::config::Config {
        rootdir: root.path().to_path_buf(),
        ..Default::default()
    };
    config.datastore.store = cli::config::DatastoreType::Memory;
    config.net.p2p_disabled = true;
    config.keyring.disabled = true;
    let schema = S::SCHEMA.map(|sdl| (http_listener.local_addr().unwrap(), sdl));
    let pg_reservation = TcpListener::bind("127.0.0.1:0").unwrap();
    let pg_address = pg_reservation.local_addr().unwrap();
    config.api.pg_address = pg_address.to_string();
    let node = cli::commands::Node::new(config, None, edge.clone())
        .await
        .unwrap()
        .with_http_listener(http_listener);
    let shutdown = node.shutdown_tx.clone();
    drop(pg_reservation);
    let task = edge.spawn(node.run());
    let responses = timeout(LIMIT, async {
        let client = connect(&edge, pg_address).await?;
        if let Some((address, sdl)) = schema {
            let response = net::http::Client::new(edge.clone())
                .post(format!("http://{address}/api/v0/collections"))
                .header("Content-Type", "text/plain")
                .body(sdl)
                .send()
                .await
                .unwrap();
            assert!(
                response.status().is_success(),
                "{}",
                response.text().await.unwrap()
            );
        }
        session.exchange(client).await
    })
    .await;
    shutdown.send(()).await.unwrap();
    timeout(LIMIT, task).await.unwrap().unwrap().unwrap();
    responses.expect("PG session timed out").unwrap()
}

async fn check_having(edge: edge::Edge, action: Having) {
    let cases: &[(&str, &str, Expected)] = match action {
        Having::ExactEquality => &[
            (
                "COUNT(*), AVG(discount)",
                "AVG(discount) = 0",
                Expected::Rows(&["zero"]),
            ),
            (
                "COUNT(*), AVG(discount)",
                "AVG(discount) <> 0",
                Expected::Rows(&["many", "tiny"]),
            ),
        ],
        Having::AggregateBinding => &[
            (
                "AVG(discount)",
                "0 = AVG(discount)",
                Expected::Refused("HAVING requires an aggregate on the left"),
            ),
            (
                "AVG(discount)",
                "AVG(other) = 0",
                Expected::Refused(
                    "HAVING aggregate must match a uniquely projected function: AVG(other)",
                ),
            ),
            (
                "AVG(discount)",
                "SUM(discount) = 0",
                Expected::Refused(
                    "HAVING aggregate must match a uniquely projected function: SUM(discount)",
                ),
            ),
            (
                "AVG(discount), AVG(other)",
                "AVG(discount) = 0",
                Expected::Refused(
                    "HAVING aggregate must match a uniquely projected function: AVG(discount)",
                ),
            ),
            (
                "COUNT(discount)",
                "COUNT(*) = 0",
                Expected::Refused(
                    "HAVING aggregate must match a uniquely projected function: COUNT(*)",
                ),
            ),
            (
                "AVG(discount)",
                "AVG(discount) = 'x'",
                Expected::Refused("HAVING requires a finite numeric literal on the right"),
            ),
            (
                "AVG(discount)",
                "AVG(discount) = 1e999",
                Expected::Refused("HAVING requires a finite numeric literal on the right"),
            ),
            (
                "AVG(discount), COUNT(*) FILTER (WHERE discount < 1)",
                "AVG(discount) = 0",
                Expected::Refused("HAVING aggregates do not support function modifiers"),
            ),
            (
                "AVG(discount)",
                "AVG(*) = 0",
                Expected::Refused("HAVING aggregates require one column argument or COUNT(*)"),
            ),
            (
                "(AVG((discount))) AS mean, COUNT(*)",
                "AVG(discount) = 0",
                Expected::Rows(&["zero"]),
            ),
            (
                "COUNT(*), AVG(discount) AS mean",
                "(AVG((discount))) = 0",
                Expected::Rows(&["zero"]),
            ),
        ],
        Having::CompoundPredicates => &[
            // The zero and many groups have two rows; tiny has just one.
            (
                "COUNT(*), AVG(discount)",
                "AVG(discount) = 0 OR AVG(discount) > 0 AND COUNT(*) = 1",
                Expected::Rows(&["tiny", "zero"]),
            ),
            (
                "COUNT(*), AVG(discount)",
                "(AVG(discount) = 0 OR AVG(discount) > 0) AND COUNT(*) = 1",
                Expected::Rows(&["tiny"]),
            ),
            (
                "AVG(discount)",
                "AVG(discount) + 0",
                Expected::Refused("unsupported HAVING operator: +"),
            ),
            (
                "AVG(discount)",
                "bucket",
                Expected::Refused("unsupported HAVING expression: bucket"),
            ),
        ],
    };
    let responses = run_session(edge, cases).await;
    for ((_, predicate, expected), response) in cases.iter().zip(responses) {
        match (expected, response) {
            (Expected::Rows(expected), Ok(mut rows)) => {
                rows.sort_unstable();
                assert_eq!(rows.as_slice(), *expected, "{predicate}");
            }
            (Expected::Refused(expected), Err(WireError::Server(body))) => {
                let message = format!("unsupported SQL: {expected}");
                assert_server_error(&body, "42601", &message, predicate);
            }
            (expected, response) => panic!("{predicate}: expected {expected:?}, got {response:?}"),
        }
    }
}

#[derive(Debug)]
enum Expected {
    Rows(&'static [&'static str]),
    Refused(&'static str),
}

#[derive(Debug, thiserror::Error)]
enum WireError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("Postgres error response: {0:?}")]
    Server(Vec<u8>),
}

fn assert_server_error(body: &[u8], code: &str, message: &str, query: &str) {
    let field = |tag| {
        body.split(|&byte| byte == 0)
            .find_map(|part| part.strip_prefix(&[tag]))
    };
    assert_eq!(field(b'S'), Some(b"ERROR".as_slice()), "{query}");
    assert_eq!(field(b'C'), Some(code.as_bytes()), "{query}");
    assert_eq!(field(b'M'), Some(message.as_bytes()), "{query}");
}

async fn connect(edge: &edge::Edge, address: SocketAddr) -> Result<TcpStream, WireError> {
    let mut client = loop {
        match TcpStream::connect(address).await {
            Ok(client) => break client,
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                edge.sleep(Duration::from_millis(10)).await;
            }
            Err(error) => return Err(error.into()),
        }
    };
    let startup = b"\0\x03\0\0user\0anonymous\0database\0test\0\0";
    client
        .write_all(&((startup.len() + 4) as u32).to_be_bytes())
        .await?;
    client.write_all(startup).await?;
    read_rows(&mut client).await?;
    Ok(client)
}

impl Session for &[(&str, &str, Expected)] {
    type Output = Vec<Result<Vec<String>, WireError>>;

    async fn exchange(self, mut client: TcpStream) -> Result<Self::Output, WireError> {
        let cases = self;

        sql(
            &mut client,
            "CREATE TABLE Readings (bucket TEXT, discount DOUBLE PRECISION, other DOUBLE PRECISION)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Readings (bucket, discount, other) \
         VALUES ('tiny', 0.00000000000000001, 1.0), ('zero', 0.0, 2.0), ('zero', 0.0, 3.0), \
                ('many', 1.0, 4.0), ('many', 1.0, 5.0)",
        )
        .await?;
        let mut responses = Vec::with_capacity(cases.len());
        for (projection, predicate, _) in cases {
            let query = format!(
                "SELECT bucket, {projection} FROM Readings GROUP BY bucket HAVING {predicate}"
            );
            match sql(&mut client, &query).await {
                Err(error @ WireError::Io(_)) => return Err(error),
                response => responses.push(response),
            }
        }
        Ok(responses)
    }
}

async fn send_query(client: &mut TcpStream, query: &str) -> Result<(), WireError> {
    client.write_all(b"Q").await?;
    client
        .write_all(&((query.len() + 5) as u32).to_be_bytes())
        .await?;
    client.write_all(query.as_bytes()).await?;
    client.write_all(b"\0").await?;
    Ok(())
}

async fn sql(client: &mut TcpStream, query: &str) -> Result<Vec<String>, WireError> {
    sql_with_tag(client, query).await.map(|(rows, _)| rows)
}

async fn read_message(client: &mut TcpStream, body: &mut Vec<u8>) -> Result<u8, WireError> {
    let mut header = [0; 5];
    client.read_exact(&mut header).await?;
    let length = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    body.resize(length - 4, 0);
    client.read_exact(body).await?;
    Ok(header[0])
}

fn text_field<'a>(fields: &mut &'a [u8]) -> &'a str {
    let length = u32::from_be_bytes(fields[..4].try_into().unwrap()) as usize;
    let (value, rest) = fields[4..].split_at(length);
    *fields = rest;
    std::str::from_utf8(value).unwrap()
}

async fn sql_with_tag(
    client: &mut TcpStream,
    query: &str,
) -> Result<(Vec<String>, Vec<u8>), WireError> {
    send_query(client, query).await?;
    read_rows(client).await
}

async fn read_rows(client: &mut TcpStream) -> Result<(Vec<String>, Vec<u8>), WireError> {
    let Messages { rows, command } = read_messages(client).await?;
    Ok((rows, command))
}

#[derive(Debug, Default)]
struct Messages {
    rows: Vec<String>,
    command: Vec<u8>,
}

async fn read_messages(client: &mut TcpStream) -> Result<Messages, WireError> {
    let mut messages = Messages::default();
    let mut body = Vec::new();
    let mut error = None;
    loop {
        match read_message(client, &mut body).await? {
            b'Z' => return error.map_or(Ok(messages), Err),
            b'C' => messages.command = std::mem::take(&mut body),
            b'E' => error = Some(WireError::Server(std::mem::take(&mut body))),
            b'D' => messages.rows.push(text_field(&mut &body[2..]).into()),
            _ => {}
        }
    }
}

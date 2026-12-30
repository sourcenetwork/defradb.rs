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
mod frames;
mod grouped_join;
mod join_width;
mod jsonb;
mod predicate_depth;
mod prepared;
mod regclass;
mod tls;

const LIMIT: Duration = Duration::from_secs(30);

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

#[derive(Clone, Copy, Debug, Serialize)]
struct ReturningColumns;

impl Action for ReturningColumns {
    type TState = State;

    fn execute(&self, state: &mut State) {
        const QUERIES: &[&str] = &[
            "CREATE TABLE Items (name TEXT)",
            "INSERT INTO Items (name) VALUES ('Ada') RETURNING absent",
            "INSERT INTO Items (name) VALUES ('Ada') RETURNING name, absent",
            "INSERT INTO Items (name) VALUES ('Ada') ON CONFLICT (name) DO NOTHING RETURNING absent",
            r#"INSERT INTO Items (name) VALUES ('Ada') RETURNING "name _docID""#,
            r#"INSERT INTO Items (name) VALUES ('Ada') RETURNING "*""#,
            "INSERT INTO Items (name) VALUES ('Ada') RETURNING absent AS name",
            "INSERT INTO Items (name) VALUES ('Ada') RETURNING Items.name",
            "INSERT INTO Items (name) VALUES ('Ada') RETURNING *",
            "INSERT INTO Items (name) VALUES ('Ada') RETURNING 1 + 1",
            "SELECT name FROM Items",
            "INSERT INTO Items (name) VALUES ('Ada') RETURNING name",
            "UPDATE Items SET name = 'changed' WHERE name = 'Ada' RETURNING absent",
            "DELETE FROM Items WHERE name = 'Ada' RETURNING name, absent",
            "INSERT INTO Items (name) VALUES ('Bea') RETURNING name, _docID",
            "SELECT name FROM Items ORDER BY name",
        ];
        let edge = edge::testing::edge();
        let mut results = state
            .block_on(edge.spawn(run_session(edge.clone(), (QUERIES, &QUERIES[1..10]))))
            .unwrap()
            .into_iter();
        let mut next = || results.next().unwrap();
        next().unwrap();
        let missing = |response, sql| {
            assert_error(response, sql, "42703", r#"column "absent" does not exist"#)
        };
        let refused = |next: &mut dyn FnMut() -> Response| {
            for sql in &QUERIES[1..4] {
                missing(next(), sql);
            }
            assert_error(
                next(),
                QUERIES[4],
                "42703",
                r#"column "name _docID" does not exist"#,
            );
            assert_error(next(), QUERIES[5], "42703", r#"column "*" does not exist"#);
            for sql in &QUERIES[6..10] {
                assert_error(
                    next(),
                    sql,
                    "42601",
                    "unsupported SQL: RETURNING requires unqualified column names",
                );
            }
        };
        refused(&mut next);
        assert!(next().unwrap().rows.is_empty());
        assert_eq!(next().unwrap().column(), ["Ada"]);
        missing(next(), QUERIES[12]);
        missing(next(), QUERIES[13]);
        let returned = next().unwrap();
        let [row] = returned.rows.as_slice() else {
            panic!("expected one row: {returned:?}")
        };
        assert_eq!(row[0].as_deref(), Some("Bea"));
        assert!(row[1].as_deref().is_some_and(|id| !id.is_empty()));
        assert_eq!(next().unwrap().column(), ["Ada", "Bea"]);
        refused(&mut next);
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.returning_columns")]
fn returning_binds_every_column_before_writing() {
    testo::action::execute::<State, ReturningColumns, ReturningColumns>(
        State::default(),
        &[ActionInstance::Sync(ReturningColumns)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct ParenthesizedAggregates;

impl Action for ParenthesizedAggregates {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(check_parenthesized_aggregates(edge.clone())))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.aggregate_parentheses")]
fn parenthesized_aggregate_arguments_resolve_columns() {
    testo::action::execute::<State, ParenthesizedAggregates, ParenthesizedAggregates>(
        State::default(),
        &[ActionInstance::Sync(ParenthesizedAggregates)],
    );
}

async fn check_parenthesized_aggregates(edge: edge::Edge) {
    const QUERIES: &[&str] = &[
        "CREATE TABLE Teams (team TEXT, bucket TEXT, points INTEGER)",
        "INSERT INTO Teams (team, bucket, points) VALUES \
         ('a', 'north', 1), ('b', 'north', 2), ('c', 'south', 5)",
        "SELECT bucket, SUM((points)) AS total, MIN(((points))) AS low, MAX((points)) AS high \
         FROM Teams GROUP BY bucket",
        "SELECT bucket, (SUM((points))) AS total FROM Teams GROUP BY bucket",
        "SELECT SUM((points)) AS total FROM Teams",
        "SELECT COUNT(*) AS total FROM Teams",
        "SELECT COUNT(1) AS total FROM Teams",
        "SELECT COUNT('x') AS total FROM Teams",
        "SELECT (COUNT(1)) AS total FROM Teams",
        "SELECT COUNT(NULL) AS total FROM Teams",
        "SELECT COUNT(DISTINCT 1) AS total FROM Teams",
        "SELECT bucket, COUNT(1) AS ones, COUNT('x') AS texts, (COUNT(1)) AS wrapped \
         FROM Teams GROUP BY bucket",
        "SELECT (SUM(points)) AS total, 1 AS marker FROM Teams",
        "SELECT (COUNT(DISTINCT points+1)) FROM Teams",
        "SELECT (SUM(1)) FROM Teams",
        "SELECT (COUNT(*) FILTER (WHERE points > 1)) FROM Teams",
        "SELECT (SUM(DISTINCT points)) FROM Teams",
        "SELECT bucket, COUNT(DISTINCT points) FROM Teams GROUP BY bucket",
        "SELECT bucket, COUNT(DISTINCT 1) AS ones FROM Teams GROUP BY bucket",
    ];
    let responses = run_session(edge, (QUERIES, &[] as &[&str])).await;
    for (query, response) in QUERIES[..2].iter().zip(&responses[..2]) {
        assert!(response.is_ok(), "{query}: {response:?}");
    }
    let grouped = responses[2].as_ref().unwrap();
    assert_eq!(
        grouped.fields,
        [("bucket", 25), ("total", 20), ("low", 20), ("high", 20)]
            .map(|(name, oid)| (name.to_owned(), oid))
    );
    let mut rows = grouped.rows.clone();
    rows.sort_unstable();
    assert_eq!(
        rows,
        [["north", "3", "1", "2"], ["south", "5", "5", "5"]]
            .map(|row| row.map(|value| Some(value.to_owned())))
    );
    let wrapped = responses[3].as_ref().unwrap();
    assert_eq!(wrapped.fields, grouped.fields[..2]);
    let mut rows = wrapped.rows.clone();
    rows.sort_unstable();
    assert_eq!(
        rows,
        [["north", "3"], ["south", "5"]].map(|row| row.map(|value| Some(value.to_owned())))
    );
    let ungrouped = responses[4].as_ref().unwrap();
    assert_eq!(
        ungrouped.fields,
        [("total", 20)].map(|(name, oid)| (name.to_owned(), oid))
    );
    assert_eq!(ungrouped.rows, [[Some("8".to_owned())]]);
    for (index, expected) in [
        (5usize, "3"),
        (6usize, "3"),
        (7usize, "3"),
        (8usize, "3"),
        (9usize, "0"),
        (10usize, "1"),
    ] {
        let query = QUERIES[index];
        let counted = responses[index].as_ref().unwrap();
        assert_eq!(
            counted.fields,
            [("total", 20)].map(|(name, oid)| (name.to_owned(), oid)),
            "{query}"
        );
        assert_eq!(
            counted.rows,
            [[Some(expected.to_owned())]],
            "{query}: {counted:?}"
        );
    }
    let grouped_counts = responses[11].as_ref().unwrap();
    assert_eq!(
        grouped_counts.fields,
        [("bucket", 25), ("ones", 20), ("texts", 20), ("wrapped", 20),]
            .map(|(name, oid)| (name.to_owned(), oid))
    );
    let mut rows = grouped_counts.rows.clone();
    rows.sort_unstable();
    assert_eq!(
        rows,
        [["north", "2", "2", "2"], ["south", "1", "1", "1"]]
            .map(|row| row.map(|value| Some(value.to_owned())))
    );
    let mut failures = Vec::new();
    for (index, query, expected) in [
        (
            12usize,
            "SELECT (SUM(points)) AS total, 1 AS marker FROM Teams",
            "unsupported SELECT expression: 1",
        ),
        (
            13usize,
            "SELECT (COUNT(DISTINCT points+1)) FROM Teams",
            "aggregates require one column argument or COUNT(*)",
        ),
        (
            14usize,
            "SELECT (SUM(1)) FROM Teams",
            "only COUNT accepts a constant argument; other aggregates require a column",
        ),
        (
            15usize,
            "SELECT (COUNT(*) FILTER (WHERE points > 1)) FROM Teams",
            "aggregates do not support function modifiers",
        ),
        (
            16usize,
            "SELECT (SUM(DISTINCT points)) FROM Teams",
            "DISTINCT is only supported for ungrouped COUNT aggregates",
        ),
        (
            17usize,
            "SELECT bucket, COUNT(DISTINCT points) FROM Teams GROUP BY bucket",
            "DISTINCT is only supported for ungrouped COUNT aggregates",
        ),
        (
            18usize,
            "SELECT bucket, COUNT(DISTINCT 1) AS ones FROM Teams GROUP BY bucket",
            "DISTINCT is only supported for ungrouped COUNT aggregates",
        ),
    ] {
        let message = format!("unsupported SQL: {expected}");
        let matches = match &responses[index] {
            Err(WireError::Server(body)) => {
                let field = |tag| {
                    body.split(|&byte| byte == 0)
                        .find_map(|part| part.strip_prefix(&[tag]))
                };
                field(b'S') == Some(b"ERROR".as_slice())
                    && field(b'C') == Some(b"42601")
                    && field(b'M') == Some(message.as_bytes())
            }
            _ => false,
        };
        if !matches {
            failures.push(format!(
                "{query}: expected 42601 {message}, got {:?}",
                responses[index]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

type Row = Vec<Option<String>>;
type Response = Result<QueryOutput, WireError>;

#[derive(Debug, Default)]
struct QueryOutput {
    fields: Vec<(String, u32)>,
    rows: Vec<Row>,
}

impl QueryOutput {
    fn column(self) -> Vec<String> {
        self.rows
            .into_iter()
            .map(|mut row| {
                assert_eq!(row.len(), 1, "expected a single column");
                row.pop().unwrap().expect("expected a non-null value")
            })
            .collect()
    }
}

/// Run each scenario against its own node and keep one session for all statements.
trait Session {
    type Output;
    const JOIN_MEMORY_BYTES: Option<usize> = None;
    const SCHEMA: Option<&'static str> = None;
    async fn exchange(self, client: TcpStream, http: SocketAddr)
        -> Result<Self::Output, WireError>;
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
    let http_address = http_listener.local_addr().unwrap();
    let pg_reservation = TcpListener::bind("127.0.0.1:0").unwrap();
    let pg_address = pg_reservation.local_addr().unwrap();
    config.api.pg_address = pg_address.to_string();
    if let Some(bytes) = S::JOIN_MEMORY_BYTES {
        config.api.pg_join_memory_bytes = bytes;
    }
    let node = cli::commands::Node::new(config, None, edge.clone())
        .await
        .unwrap()
        .with_http_listener(http_listener);
    let shutdown = node.shutdown_tx.clone();
    drop(pg_reservation);
    let task = edge.spawn(node.run());
    let responses = timeout(LIMIT, async {
        let client = connect(&edge, pg_address).await?;
        if let Some(sdl) = S::SCHEMA {
            let response = net::http::Client::new(edge.clone())
                .post(format!("http://{http_address}/api/v0/collections"))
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
        session.exchange(client, http_address).await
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
            (Expected::Rows(expected), Ok(QueryOutput { rows, .. })) => {
                let mut buckets: Vec<_> =
                    rows.iter().map(|row| row[0].as_deref().unwrap()).collect();
                buckets.sort_unstable();
                assert_eq!(buckets.as_slice(), *expected, "{predicate}");
            }
            (Expected::Refused(expected), response) => {
                let message = format!("unsupported SQL: {expected}");
                assert_error(response, predicate, "42601", &message);
            }
            (expected, response) => panic!("{predicate}: expected {expected:?}, got {response:?}"),
        }
    }
}

fn assert_error(response: Response, sql: &str, code: &str, message: &str) {
    let Err(WireError::Server(body)) = response else {
        panic!("{sql}: expected {code} {message}, got {response:?}")
    };
    assert_server_error(&body, code, message, sql);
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
    type Output = Vec<Response>;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: SocketAddr,
    ) -> Result<Self::Output, WireError> {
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

impl Session for (&[&str], &[&str]) {
    type Output = Vec<Response>;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: SocketAddr,
    ) -> Result<Self::Output, WireError> {
        let (queries, descriptions) = self;
        let mut responses = Vec::with_capacity(queries.len() + descriptions.len());
        for query in queries {
            match sql(&mut client, query).await {
                Err(error @ WireError::Io(_)) => return Err(error),
                response => responses.push(response),
            }
        }
        for query in descriptions {
            send_describe(&mut client, query).await?;
            responses.push(read_rows(&mut client).await);
        }
        Ok(responses)
    }
}

// Unnamed Parse (no supplied parameter types), Describe statement, Sync.
async fn send_describe(client: &mut TcpStream, query: &str) -> Result<(), WireError> {
    send_parse(client, query).await?;
    client.write_all(b"D\0\0\0\x06S\0S\0\0\0\x04").await?;
    Ok(())
}

async fn send_parse(client: &mut TcpStream, query: &str) -> Result<(), WireError> {
    client.write_all(b"P").await?;
    client
        .write_all(&((query.len() + 8) as u32).to_be_bytes())
        .await?;
    client.write_all(b"\0").await?;
    client.write_all(query.as_bytes()).await?;
    client.write_all(b"\0\0\0").await?;
    Ok(())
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

async fn sql(client: &mut TcpStream, query: &str) -> Response {
    sql_with_tag(client, query).await.map(|(output, _)| output)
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
) -> Result<(QueryOutput, Vec<u8>), WireError> {
    send_query(client, query).await?;
    read_output(client).await
}

async fn read_rows(client: &mut TcpStream) -> Response {
    read_output(client).await.map(|(output, _)| output)
}

async fn read_output(client: &mut TcpStream) -> Result<(QueryOutput, Vec<u8>), WireError> {
    let mut tag = Vec::new();
    let mut output = QueryOutput::default();
    let mut body = Vec::new();
    let mut error = None;
    loop {
        match read_message(client, &mut body).await? {
            b'Z' => return error.map_or(Ok((output, tag)), Err),
            b'C' => tag = std::mem::take(&mut body),
            b'T' => {
                let count = u16::from_be_bytes(body[..2].try_into().unwrap());
                let mut fields = &body[2..];
                for _ in 0..count {
                    let end = fields.iter().position(|&b| b == 0).unwrap();
                    let name = std::str::from_utf8(&fields[..end]).unwrap().to_owned();
                    fields = &fields[end + 1..];
                    // Table OID and attribute number precede the type OID.
                    let oid = u32::from_be_bytes(fields[6..10].try_into().unwrap());
                    output.fields.push((name, oid));
                    fields = &fields[18..];
                }
                assert!(
                    fields.is_empty(),
                    "unexpected trailing RowDescription fields"
                );
            }
            b'E' => error = Some(WireError::Server(std::mem::take(&mut body))),
            b'D' => {
                let count = u16::from_be_bytes(body[..2].try_into().unwrap());
                let mut fields = &body[2..];
                let mut row = Vec::with_capacity(usize::from(count));
                for _ in 0..count {
                    let length = i32::from_be_bytes(fields[..4].try_into().unwrap());
                    fields = &fields[4..];
                    if length == -1 {
                        row.push(None);
                    } else {
                        let (value, rest) = fields.split_at(usize::try_from(length).unwrap());
                        row.push(Some(std::str::from_utf8(value).unwrap().to_owned()));
                        fields = rest;
                    }
                }
                assert!(fields.is_empty(), "unexpected trailing DataRow fields");
                output.rows.push(row);
            }
            _ => {}
        }
    }
}

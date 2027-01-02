use integration_test::test_case::State;
use nuclei::io::{AsyncReadExt, AsyncWriteExt};
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{read_rows, run_session, sql, Session, WireError};

pub(super) async fn send_requests(
    client: &mut TcpStream,
    requests: &[(u8, &[u8])],
) -> Result<(), WireError> {
    for &(tag, body) in requests {
        client.write_all(&[tag]).await?;
        client
            .write_all(&((body.len() + 4) as u32).to_be_bytes())
            .await?;
        client.write_all(body).await?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Serialize)]
enum Describe {
    Empty,
    Expired,
}

impl Action for Describe {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

async fn expired_login(address: std::net::SocketAddr) -> Result<TcpStream, WireError> {
    use identity::Identity as _;

    let signer =
        identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
    let did = signer.did().unwrap().to_string();
    let mut client = TcpStream::connect(address).await?;
    let startup = format!("\0\x03\0\0user\0{did}\0database\0test\0\0");
    client
        .write_all(&((startup.len() + 4) as u32).to_be_bytes())
        .await?;
    client.write_all(startup.as_bytes()).await?;
    let mut body = Vec::new();
    assert_eq!(super::read_message(&mut client, &mut body).await?, b'R');
    assert_eq!(body, 3u32.to_be_bytes());

    // Within the login clock skew, but already expired for session operations.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let claims = serde_json::json!({
        "sub": signer.pub_key().to_hex_string(), "iss": did, "exp": now - 5,
        "nbf": now - 600, "iat": now - 600, "aud": [address.to_string()], "key_type": "ed25519",
    });
    let mut password = identity::sign_claims(&signer, &claims).unwrap();
    password.push(0);
    send_requests(&mut client, &[(b'p', &password)]).await?;
    read_rows(&mut client).await?;
    Ok(client)
}

impl Session for Describe {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        let address = client.peer_addr()?;
        let mut body = Vec::new();
        let queries: &[&str] = match self {
            Self::Empty => &["", "/* current_schema */"],
            Self::Expired => &["SELECT u.name FROM Users u JOIN Posts p ON u.name = p.author"],
        };
        for (sql, portal) in queries.iter().flat_map(|sql| [(*sql, false), (*sql, true)]) {
            if matches!(self, Self::Expired) {
                client = expired_login(address).await?;
            }
            super::send_parse(&mut client, sql).await?;
            if portal {
                // Unnamed portal and statement, no formats or parameter values.
                send_requests(&mut client, &[(b'B', &[0; 8])]).await?;
            }
            let target = if portal { b"P\0" } else { b"S\0" };
            send_requests(&mut client, &[(b'D', target)]).await?;
            if portal && matches!(self, Self::Empty) {
                send_requests(&mut client, &[(b'E', &[0; 5])]).await?;
            }
            send_requests(&mut client, &[(b'S', &[])]).await?;
            assert_eq!(super::read_message(&mut client, &mut body).await?, b'1');
            if portal {
                assert_eq!(super::read_message(&mut client, &mut body).await?, b'2');
            }
            match self {
                Self::Empty => {
                    if !portal {
                        assert_eq!(super::read_message(&mut client, &mut body).await?, b't');
                        assert_eq!(body, [0, 0]);
                    }
                    assert_eq!(super::read_message(&mut client, &mut body).await?, b'n');
                    assert!(body.is_empty());
                    if portal {
                        assert_eq!(super::read_message(&mut client, &mut body).await?, b'I');
                        assert!(body.is_empty());
                    }
                    assert_eq!(super::read_message(&mut client, &mut body).await?, b'Z');
                }
                Self::Expired => {
                    assert_eq!(super::read_message(&mut client, &mut body).await?, b'E');
                    for field in [b"SFATAL".as_slice(), b"C28000", b"Mauth token has expired"] {
                        assert!(
                            body.split(|b| *b == 0).any(|part| part == field),
                            "{body:?}"
                        );
                    }
                }
            }
        }
        if matches!(self, Self::Empty) {
            sql(&mut client, "BEGIN").await?;
            let Err(WireError::Server(_)) = sql(&mut client, "SELECT (").await else {
                panic!("expected a syntax error");
            };
            for portal in [false, true] {
                let empty = "/* current_schema */";
                if portal {
                    super::send_parse(&mut client, empty).await?;
                    send_requests(
                        &mut client,
                        &[(b'B', &[0; 8]), (b'E', &[0; 5]), (b'S', &[])],
                    )
                    .await?;
                    assert_eq!(super::read_message(&mut client, &mut body).await?, b'1');
                    assert_eq!(super::read_message(&mut client, &mut body).await?, b'2');
                } else {
                    super::send_query(&mut client, empty).await?;
                }
                assert_eq!(super::read_message(&mut client, &mut body).await?, b'I');
                assert!(body.is_empty());
                assert_eq!(super::read_message(&mut client, &mut body).await?, b'Z');
                assert_eq!(body, b"E");
            }
            let Err(WireError::Server(aborted)) = sql(&mut client, "SELECT 1").await else {
                panic!("empty query cleared the transaction error");
            };
            assert!(aborted.split(|b| *b == 0).any(|field| field == b"C25P02"));
            sql(&mut client, "ROLLBACK").await?;
            // Parse must fail before the queued Bind, even without Describe.
            for malformed in [
                "SELECT oid, typname FROM pg_catalog.pg_type WHERE (",
                "SELECT 1; SELECT 2",
            ] {
                super::send_parse(&mut client, malformed).await?;
                send_requests(&mut client, &[(b'B', &[0; 8]), (b'S', &[])]).await?;
                assert_eq!(super::read_message(&mut client, &mut body).await?, b'E');
                assert!(body.split(|b| *b == 0).any(|field| field == b"C42601"));
                assert_eq!(super::read_message(&mut client, &mut body).await?, b'Z');
                assert_eq!(body, b"I");
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.auth.pg_session")]
fn expired_describe_ends_the_session() {
    testo::action::execute::<State, Describe, Describe>(
        State::default(),
        &[ActionInstance::Sync(Describe::Expired)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.empty_describe", "defra.pg_compat.parse.syntax")]
fn empty_describe_returns_no_data() {
    testo::action::execute::<State, Describe, Describe>(
        State::default(),
        &[ActionInstance::Sync(Describe::Empty)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct ParseSyntax;

impl Action for ParseSyntax {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let mut messages = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap()
            .into_iter();
        for code in [b"C42601", b"C26000", b"C26000"] {
            let (tag, body) = messages.next().unwrap();
            assert_eq!(tag, b'E');
            assert!(
                body.split(|&b| b == 0).any(|field| field == code),
                "{body:?}"
            );
            let (tag, body) = messages.next().unwrap();
            assert_eq!(tag, b'Z');
            assert_eq!(body, b"I");
        }
        for sql in ["SELECT $1", "ABORT", "TABLE t"] {
            let (tag, body) = messages.next().unwrap();
            assert_eq!(tag, b'1', "expected ParseComplete for {sql}: {body:?}");
            assert!(body.is_empty());
            let (tag, body) = messages.next().unwrap();
            assert_eq!(tag, b'Z');
            assert_eq!(body, b"I");
        }
        assert!(messages.next().is_none());
    }
}

impl Session for ParseSyntax {
    type Output = Vec<(u8, Vec<u8>)>;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        let valid = b"good\0SELECT $1\0\0\0";
        let requests: &[(u8, &[u8])] = &[
            (b'P', b"bad\0SELECT (\0\0\0"),
            (b'P', valid),
            (b'S', b""),
            (b'B', b"\0bad\0\0\0\0\0\0\0"),
            (b'S', b""),
            (b'B', b"\0good\0\0\0\0\x01\xff\xff\xff\xff\0\0"),
            (b'S', b""),
            (b'P', valid),
            (b'S', b""),
            // Parse accepts the transaction alias and does not bind TABLE's source.
            (b'P', b"abort\0ABORT\0\0\0"),
            (b'S', b""),
            (b'P', b"table\0TABLE t\0\0\0"),
            (b'S', b""),
        ];
        let mut messages = Vec::with_capacity(12);
        for group in requests.split_inclusive(|(tag, _)| *tag == b'S') {
            send_requests(&mut client, group).await?;
            loop {
                let mut body = Vec::new();
                let tag = super::read_message(&mut client, &mut body).await?;
                messages.push((tag, body));
                if tag == b'Z' {
                    break;
                }
            }
        }
        send_requests(&mut client, &[(b'X', b"")]).await?;
        Ok(messages)
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.parse.syntax")]
fn syntax_errors_stop_the_group_before_parse_complete() {
    testo::action::execute::<State, ParseSyntax, ParseSyntax>(
        State::default(),
        &[ActionInstance::Sync(ParseSyntax)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Prepared;

impl Action for Prepared {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let messages = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        let types = messages.iter().find(|(tag, _)| *tag == b't').unwrap();
        assert_eq!(&types.1[..2], &2u16.to_be_bytes());
        assert_eq!(types.1.len(), 2 + 2 * 4);
        let mut errors = messages.iter().filter(|(tag, _)| *tag == b'E');
        let bind = errors.next().unwrap();
        assert!(bind.1.split(|b| *b == 0).any(|part| part == b"C08P01"));
        let describe = errors.next().unwrap();
        assert!(describe.1.split(|b| *b == 0).any(|part| part == b"C26000"));
        let unnamed = errors.next().unwrap();
        let mut fields = unnamed.1.split(|b| *b == 0);
        assert!(fields.clone().any(|field| field == b"C08P01"));
        assert!(fields.any(|field| {
            field == br#"Mbind message supplies 0 parameters, but prepared statement "" requires 1"#
        }));
        assert!(
            errors.next().is_none(),
            "unexpected error after the unnamed Bind refusal"
        );
        assert!(
            !messages.iter().any(|(tag, _)| *tag == b'2'),
            "unexpected BindComplete"
        );
    }
}

impl Session for Prepared {
    type Output = Vec<(u8, Vec<u8>)>;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        // Parse declares one text type, but the query uses two parameters.
        // Describe must expose both, and Bind with one NULL must be refused.
        let requests: &[(u8, &[u8])] = &[
            (b'P', b"stmt\0SELECT $1, $2\0\0\x01\0\0\0\x19"),
            (b'D', b"Sstmt\0"),
            (b'B', b"\0stmt\0\0\0\0\x01\xff\xff\xff\xff\0\0"),
            (b'S', b""),
            // A refused Bind must not leave an unnamed portal to describe.
            (b'D', b"P\0"),
            (b'S', b""),
            (b'P', b"\0SELECT $1\0\0\0"),
            (b'B', &[0; 8]),
            (b'S', b""),
        ];
        send_requests(&mut client, requests).await?;
        let mut messages = Vec::new();
        let mut ready = 0;
        loop {
            let mut header = [0; 5];
            client.read_exact(&mut header).await?;
            let length = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
            let mut body = vec![0; length - 4];
            client.read_exact(&mut body).await?;
            if header[0] == b'Z' {
                ready += 1;
                if ready == 3 {
                    return Ok(messages);
                }
                continue;
            }
            messages.push((header[0], body));
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.pgwire.prepared.arity")]
fn describe_and_bind_use_the_same_parameter_count() {
    testo::action::execute::<State, Prepared, Prepared>(
        State::default(),
        &[ActionInstance::Sync(Prepared)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct PageBounds;

impl Action for PageBounds {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for PageBounds {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for ddl in [
            "CREATE TABLE Items (code TEXT)",
            "INSERT INTO Items (code) VALUES ('C'), ('A'), ('B')",
            "CREATE TABLE Matches (code TEXT)",
            "INSERT INTO Matches (code) VALUES ('B')",
        ] {
            sql(&mut client, ddl).await?;
        }
        let empty = sql(
            &mut client,
            "SELECT code FROM Items WHERE code = 'A' LIMIT 0",
        )
        .await?;
        assert_eq!(empty.fields, [("code".to_owned(), 25)]);
        assert!(empty.rows.is_empty());
        type Page = (
            Option<&'static str>,
            Option<&'static str>,
            &'static [&'static str],
        );
        let pages: &[Page] = &[
            (None, Some("1"), &["B", "C"]),
            (Some("1"), None, &["A"]),
            (None, None, &["A", "B", "C"]),
            (Some("1"), Some("1"), &["B"]),
            (Some("0"), None, &[]),
            (Some("0"), Some("1"), &[]),
            (None, Some("0"), &["A", "B", "C"]),
        ];
        let joined: &[Page] = &[
            (None, Some("1"), &[]),
            (Some("1"), None, &["B"]),
            (None, None, &["B"]),
            (Some("0"), None, &[]),
        ];
        for (query, cases) in [
            ("SELECT code FROM Items ORDER BY code", pages),
            (
                "SELECT i.code FROM Items i JOIN Matches m ON i.code = m.code",
                joined,
            ),
        ] {
            for &(limit, offset, expected) in cases {
                let statement = format!(
                    "{query} LIMIT {} OFFSET {}",
                    limit.unwrap_or("NULL"),
                    offset.unwrap_or("NULL")
                );
                assert_eq!(
                    sql(&mut client, &statement).await?.column(),
                    expected,
                    "{statement}"
                );
            }
            // Bind the same statement repeatedly with SQL nulls (length -1)
            // and text counts, not the string "NULL".
            super::send_parse(&mut client, &format!("{query} LIMIT $1 OFFSET $2")).await?;
            for &(limit, offset, expected) in cases {
                let mut bind = vec![0, 0, 0, 0, 0, 2];
                for value in [limit, offset] {
                    if let Some(value) = value {
                        bind.extend_from_slice(&(value.len() as i32).to_be_bytes());
                        bind.extend_from_slice(value.as_bytes());
                    } else {
                        bind.extend_from_slice(&(-1i32).to_be_bytes());
                    }
                }
                bind.extend_from_slice(&[0, 0]);
                send_requests(&mut client, &[(b'B', &bind), (b'E', &[0; 5]), (b'S', &[])]).await?;
                assert_eq!(
                    read_rows(&mut client).await?.column(),
                    expected,
                    "{query}: {limit:?}, {offset:?}"
                );
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.null_window")]
fn null_page_bounds_are_omitted_independently() {
    testo::action::execute::<State, PageBounds, PageBounds>(
        State::default(),
        &[ActionInstance::Sync(PageBounds)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct DeleteRange;

impl Action for DeleteRange {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for DeleteRange {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Items (n BIGINT)").await?;
        sql(
            &mut client,
            "INSERT INTO Items (n) VALUES (1), (-9223372036854775808)",
        )
        .await?;
        for literal in [
            "- -18446744073709551616",
            "- - -9223372036854775809",
            "18446744073709551616",
            "-9223372036854775809",
            "+ -18446744073709551615",
            "- 18446744073709551616",
        ] {
            let query = format!("DELETE FROM Items WHERE n = {literal}");
            let Err(WireError::Server(error)) = sql(&mut client, &query).await else {
                panic!("expected integer range refusal: {query}");
            };
            assert!(error.split(|b| *b == 0).any(|f| f == b"C42601"));
            assert!(error
                .split(|b| *b == 0)
                .any(|f| f == b"Munsupported SQL: DELETE filter integer out of range"));
        }
        sql(
            &mut client,
            "DELETE FROM Items WHERE n = - -18446744073709551615",
        )
        .await?;
        let mut remaining = sql(&mut client, "SELECT n FROM Items").await?.column();
        remaining.sort();
        assert_eq!(remaining, ["-9223372036854775808", "1"]);
        sql(
            &mut client,
            "DELETE FROM Items WHERE n = - - -9223372036854775808",
        )
        .await?;
        assert_eq!(
            sql(&mut client, "SELECT n FROM Items").await?.column(),
            ["1"]
        );
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.parents", "defra.pg_compat.signed_literals")]
fn delete_refuses_unrepresentable_integer_filters() {
    testo::action::execute::<State, DeleteRange, DeleteRange>(
        State::default(),
        &[ActionInstance::Sync(DeleteRange)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Execute;

impl Action for Execute {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let rows = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert_eq!(rows, ["$1"]);
    }
}

impl Session for Execute {
    type Output = Vec<String>;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(&mut client, "CREATE TABLE Labels (name TEXT, marker TEXT)").await?;
        sql(
            &mut client,
            "INSERT INTO Labels (name, marker) VALUES ('Alice', '$1'), ('Alice', 'Alice'), ('Bob', '$1')",
        )
        .await?;
        // Bind Alice once. The quoted '$1' must remain a literal filter.
        let requests: &[(u8, &[u8])] = &[
            (
                b'P',
                b"\0SELECT marker FROM Labels WHERE name = $1 AND marker = '$1'\0\0\0",
            ),
            (b'B', b"\0\0\0\0\0\x01\0\0\0\x05Alice\0\0"),
            (b'E', b"\0\0\0\0\0"),
            (b'S', b""),
        ];
        send_requests(&mut client, requests).await?;
        Ok(read_rows(&mut client).await?.column())
    }
}

#[test]
#[mantra_macros::req_test("defra.pgwire.prepared.arity")]
fn execute_preserves_literal_parameter_text() {
    testo::action::execute::<State, Execute, Execute>(
        State::default(),
        &[ActionInstance::Sync(Execute)],
    );
}

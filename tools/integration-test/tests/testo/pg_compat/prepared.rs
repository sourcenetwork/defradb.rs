use integration_test::test_case::State;
use nuclei::io::{AsyncReadExt, AsyncWriteExt};
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{read_rows, run_session, sql, Session, WireError};

async fn send_requests(client: &mut TcpStream, requests: &[(u8, &[u8])]) -> Result<(), WireError> {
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

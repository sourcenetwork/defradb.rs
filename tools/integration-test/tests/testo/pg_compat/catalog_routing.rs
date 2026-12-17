use integration_test::test_case::State;
use nuclei::io::AsyncWriteExt;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{read_message, run_session, sql, Session, WireError};

const TEXT: u32 = 25;

#[derive(Clone, Copy, Debug, Serialize)]
struct CatalogRouting;

impl Action for CatalogRouting {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for CatalogRouting {
    type Output = ();

    async fn exchange(self, mut client: TcpStream) -> Result<Self::Output, WireError> {
        sql(
            &mut client,
            "CREATE TABLE pg_events (bucket TEXT, value INT)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO pg_events (bucket, value) VALUES ('a', 1), ('a', 2), ('b', 3)",
        )
        .await?;
        let mut buckets = sql(
            &mut client,
            "SELECT bucket, COUNT(*) AS n FROM pg_events /* pg_catalog */ \
             GROUP BY bucket HAVING COUNT(*) > 0",
        )
        .await?;
        buckets.sort_unstable();
        assert_eq!(buckets, ["a", "b"]);

        let query = "SELECT table_name AS name FROM information_schema.tables \
            WHERE table_schema = $1 AND table_name = 'pg_events'";
        let parse = format!("s\0{query}\0\0\0");
        send_message(&mut client, b'P', parse.as_bytes()).await?;
        send_message(&mut client, b'D', b"Ss\0").await?;
        send_message(&mut client, b'S', b"").await?;
        let described = read_until_ready(&mut client).await?;
        assert_columns(&described, &[("name", TEXT)]);

        let mut bind = vec![0];
        bind.extend_from_slice(b"s\0\0\0\0\x01");
        bind.extend_from_slice(&(b"public".len() as u32).to_be_bytes());
        bind.extend_from_slice(b"public\0\0");
        send_message(&mut client, b'B', &bind).await?;
        send_message(&mut client, b'D', b"P\0").await?;
        send_message(&mut client, b'E', b"\0\0\0\0\0").await?;
        send_message(&mut client, b'S', b"").await?;
        let executed = read_until_ready(&mut client).await?;
        assert_columns(&executed, &[("name", TEXT)]);
        let rows = data_rows(&executed);
        assert_eq!(rows, [[Some("pg_events")]]);

        let refusal = sql(
            &mut client,
            "SELECT table_name FROM information_schema.tables GROUP BY table_name",
        )
        .await
        .expect_err("unsupported catalog shape was executed");
        let WireError::Server(body) = refusal else {
            panic!("expected a server refusal, got {refusal:?}");
        };
        let field = |tag| {
            body.split(|&byte| byte == 0)
                .find_map(|part| part.strip_prefix(&[tag]))
        };
        assert_eq!(field(b'C'), Some(b"0A000".as_slice()));
        assert_eq!(
            field(b'M'),
            Some(
                b"unsupported SQL: grouping or HAVING in PostgreSQL catalog queries is not supported"
                    .as_slice()
            )
        );
        Ok(())
    }
}

async fn send_message(client: &mut TcpStream, tag: u8, body: &[u8]) -> Result<(), WireError> {
    client.write_all(&[tag]).await?;
    client
        .write_all(&((body.len() + 4) as u32).to_be_bytes())
        .await?;
    client.write_all(body).await?;
    Ok(())
}

async fn read_until_ready(client: &mut TcpStream) -> Result<Vec<(u8, Vec<u8>)>, WireError> {
    let mut messages = Vec::new();
    loop {
        let mut body = Vec::new();
        let tag = read_message(client, &mut body).await?;
        if tag == b'Z' {
            return Ok(messages);
        }
        messages.push((tag, body));
    }
}

fn assert_columns(messages: &[(u8, Vec<u8>)], expected: &[(&str, u32)]) {
    let descriptions = messages
        .iter()
        .filter_map(|(tag, body)| (*tag == b'T').then_some(body.as_slice()))
        .collect::<Vec<_>>();
    assert!(!descriptions.is_empty(), "missing RowDescription");
    for body in descriptions {
        assert_eq!(
            u16::from_be_bytes(body[..2].try_into().unwrap()) as usize,
            expected.len()
        );
        let mut fields = &body[2..];
        for &(name, oid) in expected {
            let end = fields.iter().position(|byte| *byte == 0).unwrap();
            assert_eq!(&fields[..end], name.as_bytes());
            fields = &fields[end + 1..];
            assert_eq!(u32::from_be_bytes(fields[6..10].try_into().unwrap()), oid);
            fields = &fields[18..];
        }
        assert!(fields.is_empty());
    }
}

fn data_rows(messages: &[(u8, Vec<u8>)]) -> Vec<Vec<Option<&str>>> {
    messages
        .iter()
        .filter_map(|(tag, body)| (*tag == b'D').then_some(body.as_slice()))
        .map(|body| {
            let count = u16::from_be_bytes(body[..2].try_into().unwrap());
            let mut fields = &body[2..];
            let mut row = Vec::with_capacity(count as usize);
            for _ in 0..count {
                let len = i32::from_be_bytes(fields[..4].try_into().unwrap());
                fields = &fields[4..];
                if len < 0 {
                    row.push(None);
                } else {
                    let len = len as usize;
                    let (value, rest) = fields.split_at(len);
                    fields = rest;
                    row.push(Some(std::str::from_utf8(value).unwrap()));
                }
            }
            assert!(fields.is_empty());
            row
        })
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog")]
fn catalog_routing_keeps_user_tables_and_catalog_projections_consistent() {
    testo::action::execute::<State, CatalogRouting, CatalogRouting>(
        State::default(),
        &[ActionInstance::Sync(CatalogRouting)],
    );
}

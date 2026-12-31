use integration_test::test_case::State;
use nuclei::io::AsyncWriteExt;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_server_error, read_message, run_session, sql, Session, WireError};

mod concurrent_index;
mod joins;
mod nulls;
mod plus;
mod routing;

#[derive(Clone, Copy, Debug, Serialize)]
struct Routing;

const UNSUPPORTED: &str = "SELECT typname FROM pg_catalog.pg_type HAVING COUNT(*) = 1";

impl Action for Routing {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let (groups, refused, tables, relations) = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        groups.assert_columns(&["origin", "count"]);
        assert_eq!(
            groups.rows,
            [b"\0\x02\0\0\0\x12pg_catalog.pg_type\0\0\0\x011".as_slice()]
        );
        let Err(WireError::Server(body)) = refused else {
            panic!("{UNSUPPORTED}: expected a catalog refusal, got {refused:?}");
        };
        assert_server_error(
            &body,
            "0A000",
            "this catalog operation is not supported over the Postgres wire protocol",
            UNSUPPORTED,
        );
        tables.assert_columns(&["table_name"]);
        assert_eq!(tables.rows, [b"\0\x01\0\0\0\x09pg_events".as_slice()]);
        relations.assert_columns(&["table_schema", "table_name", "type", "rls_enabled"]);
        assert_eq!(
            relations.rows,
            [
                b"\0\x04\0\0\0\x06public\0\0\0\x09pg_events\0\0\0\x05table\0\0\0\x05false"
                    .as_slice()
            ]
        );
    }
}

impl Session for Routing {
    type Output = (Reply, super::Response, Reply, Reply);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(
            &mut client,
            "CREATE TABLE pg_events (origin TEXT, active BOOLEAN, marker INTEGER)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO pg_events (origin, active, marker) VALUES \
             ('pg_catalog.pg_type', true, 1), ('pg_catalog.pg_type', false, 2), \
             ('other', true, 3), ('other', true, 4)",
        )
        .await?;
        // The first group needs the typed WHERE; the second needs HAVING.
        send(
            &mut client,
            b'Q',
            b"SELECT origin, COUNT(*) FROM pg_events /* pg_catalog.pg_type */ \
             WHERE active = 'true' GROUP BY origin HAVING COUNT(*) = 1\0",
        )
        .await?;
        let groups = read_reply(&mut client).await?;
        let refused = sql(&mut client, UNSUPPORTED).await;
        send(
            &mut client,
            b'Q',
            b"SELECT table_name FROM information_schema.tables \
              WHERE (table_schema = 'public' AND (table_name = 'pg_events'))\0",
        )
        .await?;
        let tables = read_reply(&mut client).await?;
        send(
            &mut client,
            b'Q',
            b"SELECT n.nspname AS table_schema, c.relname AS table_name, \
              CASE WHEN c.relkind = 'r' THEN 'table' WHEN c.relkind = 'v' THEN 'view' \
              WHEN c.relkind = 'm' THEN 'materialized_view' END AS type, c.relrowsecurity AS rls_enabled \
              FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
              WHERE c.relkind IN ('r','v','m') AND n.nspname = 'public'\0",
        ).await?;
        let relations = read_reply(&mut client).await?;
        Ok((groups, refused, tables, relations))
    }
}

#[test]
#[mantra_macros::req_test(
    "defra.pg_compat.catalog.routing",
    "defra.pg_compat.catalog.projection"
)]
fn catalog_routing_preserves_user_having() {
    testo::action::execute::<State, Routing, Routing>(
        State::default(),
        &[ActionInstance::Sync(Routing)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Prepared;

#[derive(Default)]
struct Reply {
    description: Vec<u8>,
    rows: Vec<Vec<u8>>,
}

impl Reply {
    fn assert_columns(&self, expected: &[&str]) {
        let mut fields = self.description.as_slice();
        assert_eq!(fields[..2], (expected.len() as u16).to_be_bytes());
        fields = &fields[2..];
        for name in expected {
            let metadata = fields.strip_prefix(name.as_bytes()).expect("column name");
            // Zero terminator followed by 18 bytes of field metadata.
            assert_eq!(metadata[0], 0);
            fields = &metadata[19..];
        }
        assert!(fields.is_empty());
    }
}

impl Action for Prepared {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let [empty, one, refused] = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert_eq!(empty.description, one.description);
        assert!(
            refused.description.is_empty(),
            "no RowDescription for unsupported SQL"
        );
        empty.assert_columns(&["oid", "typname"]);
        assert!(empty.rows.is_empty());
        // DataRow: two text fields, each preceded by its four-byte length.
        assert_eq!(one.rows, [b"\0\x02\0\0\0\x0225\0\0\0\x04text".as_slice()]);
    }
}

impl Session for Prepared {
    type Output = [Reply; 3];

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        send(
            &mut client,
            b'P',
            b"stmt\0SELECT * FROM pg_catalog.pg_type WHERE typname = 'text' LIMIT $1\0\0\x01\0\0\0\x19",
        )
        .await?;
        send(&mut client, b'D', b"Sstmt\0").await?;
        send(&mut client, b'S', b"").await?;
        let statement = read_reply(&mut client).await?;
        let empty = describe_and_execute(&mut client, "stmt", "0").await?;
        assert_eq!(empty.description, statement.description);
        for limit in ["-1", "9223372036854775808"] {
            // Sync closes the unnamed portal. Describe and execute it in one
            // exchange, checking BindComplete and NoData before the error.
            bind_portal(&mut client, "stmt", Some(limit)).await?;
            send(&mut client, b'D', b"P\0").await?;
            send(&mut client, b'E', b"\0\0\0\0\0").await?;
            send(&mut client, b'S', b"").await?;
            let mut message = Vec::new();
            assert_eq!(read_message(&mut client, &mut message).await?, b'2');
            assert_eq!(read_message(&mut client, &mut message).await?, b'n');
            let Err(WireError::Server(body)) = read_reply(&mut client).await else {
                panic!("expected Execute to reject LIMIT {limit}");
            };
            assert_server_error(
                &body,
                "0A000",
                "this catalog operation is not supported over the Postgres wire protocol",
                limit,
            );
        }
        let one = describe_and_execute(&mut client, "stmt", "1").await?;
        for limit in ["+1", "9223372036854775807"] {
            let portal = describe_and_execute(&mut client, "stmt", limit).await?;
            assert_eq!(portal.description, one.description, "LIMIT {limit}");
            assert_eq!(portal.rows, one.rows, "LIMIT {limit}");
        }
        send(
            &mut client,
            b'P',
            b"signed\0SELECT * FROM pg_catalog.pg_type ORDER BY oid LIMIT +$1 OFFSET +$1\0\0\x01\0\0\0\x19",
        )
        .await?;
        send(&mut client, b'D', b"Ssigned\0").await?;
        send(&mut client, b'S', b"").await?;
        let signed = read_reply(&mut client).await?;
        assert_eq!(signed.description, one.description);
        let portal = describe_and_execute(&mut client, "signed", "1").await?;
        assert_eq!(portal.description, signed.description);
        // Skip bool (16) and return only int8 (20).
        assert_eq!(
            portal.rows,
            [b"\0\x02\0\0\0\x0220\0\0\0\x04int8".as_slice()]
        );
        sql(&mut client, "CREATE TABLE Visible (name TEXT)").await?;
        send(
            &mut client,
            b'P',
            b"schemas\0SELECT table_name FROM information_schema.tables WHERE table_schema IN ($1)\0\0\x01\0\0\0\x19",
        ).await?;
        send(&mut client, b'D', b"Sschemas\0").await?;
        send(&mut client, b'S', b"").await?;
        let schemas = read_reply(&mut client).await?;
        schemas.assert_columns(&["table_name"]);
        let numeric = describe_and_execute(&mut client, "schemas", "123").await?;
        assert_eq!(numeric.description, schemas.description);
        assert!(numeric.rows.is_empty());
        send(
            &mut client,
            b'P',
            b"bad\0SELECT * FROM pg_catalog.pg_class\0\0\0",
        )
        .await?;
        send(&mut client, b'D', b"Sbad\0").await?;
        send(&mut client, b'S', b"").await?;
        let refused = read_reply(&mut client).await?;
        for (suffix, value) in [("WHERE typname = $1", None), ("LIMIT $1", Some("abc"))] {
            let mut parse = format!("\0SELECT * FROM pg_catalog.pg_type {suffix}\0").into_bytes();
            parse.extend_from_slice(b"\0\x01\0\0\0\x19");
            send(&mut client, b'P', &parse).await?;
            let portal = describe_portal(&mut client, "", value).await?;
            assert!(portal.description.is_empty(), "{suffix}: {value:?}");
        }
        assert_invalid_parameter(&mut client, "SELECT * FROM pg_catalog.pg_type LIMIT $0").await?;
        Ok([empty, one, refused])
    }
}

async fn assert_invalid_parameter(client: &mut TcpStream, query: &str) -> Result<(), WireError> {
    send(client, b'P', format!("\0{query}\0\0\0").as_bytes()).await?;
    send(client, b'S', b"").await?;
    let mut body = Vec::new();
    assert_eq!(read_message(client, &mut body).await?, b'E', "{query}");
    assert_server_error(
        &body,
        "42P02",
        "parameter number must be between 1 and 65535",
        query,
    );
    assert_eq!(read_message(client, &mut body).await?, b'Z', "{query}");
    Ok(())
}

async fn describe_and_execute(
    client: &mut TcpStream,
    statement: &str,
    value: &str,
) -> Result<Reply, WireError> {
    bind_portal(client, statement, Some(value)).await?;
    send(client, b'D', b"P\0").await?;
    execute_portal(client).await
}

async fn describe_portal(
    client: &mut TcpStream,
    statement: &str,
    value: Option<&str>,
) -> Result<Reply, WireError> {
    bind_portal(client, statement, value).await?;
    send(client, b'D', b"P\0").await?;
    send(client, b'S', b"").await?;
    read_reply(client).await
}

async fn execute_portal(client: &mut TcpStream) -> Result<Reply, WireError> {
    send(client, b'E', b"\0\0\0\0\0").await?;
    send(client, b'S', b"").await?;
    read_reply(client).await
}

async fn read_reply(client: &mut TcpStream) -> Result<Reply, WireError> {
    let mut reply = Reply::default();
    let mut error = None;
    let mut body = Vec::new();
    loop {
        match read_message(client, &mut body).await? {
            b'T' => reply.description = std::mem::take(&mut body),
            b'D' => reply.rows.push(std::mem::take(&mut body)),
            b'E' => error = Some(WireError::Server(std::mem::take(&mut body))),
            b'Z' => return error.map_or(Ok(reply), Err),
            _ => {}
        }
    }
}

async fn send(client: &mut TcpStream, tag: u8, body: &[u8]) -> Result<(), WireError> {
    client.write_all(&[tag]).await?;
    client
        .write_all(&((body.len() + 4) as u32).to_be_bytes())
        .await?;
    client.write_all(body).await?;
    Ok(())
}

#[test]
#[mantra_macros::req_test(
    "defra.pg_compat.catalog.projection",
    "defra.pg_compat.catalog.prepared"
)]
fn prepared_catalog_preserves_projection() {
    testo::action::execute::<State, Prepared, Prepared>(
        State::default(),
        &[ActionInstance::Sync(Prepared)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Typed;

impl Action for Typed {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let (union, joined, updated) = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert_eq!(
            union.rows,
            [
                b"\0\x01\0\0\0\x04left".as_slice(),
                b"\0\x01\0\0\0\x05right".as_slice(),
            ]
        );
        assert_eq!(joined.rows, [b"\0\x01\0\0\0\x05right".as_slice()]);
        assert_eq!(updated.rows, [b"\0\x01\0\0\0\x0c+15551234567".as_slice()]);
    }
}

impl Session for Typed {
    type Output = (Reply, Reply, Reply);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        for query in [
            "CREATE TABLE Labels (bucket TEXT, active TEXT, label TEXT, name TEXT)",
            "CREATE TABLE Flags (bucket TEXT, active BOOLEAN, label TEXT)",
            "INSERT INTO Labels (bucket, active, label, name) VALUES ('x', 'true', 'left', '123')",
            "INSERT INTO Flags (bucket, active, label) VALUES ('x', true, 'right'), ('x', false, 'other')",
        ] {
            sql(&mut client, query).await?;
        }
        let pattern = bind_text(
            &mut client,
            "SELECT name FROM Labels WHERE name LIKE $1",
            "123",
        )
        .await?;
        assert_eq!(pattern.rows, [b"\0\x01\0\0\0\x03123".as_slice()]);
        let joined_text =
            "SELECT a.name FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE a.name =";
        let quoted = sql(&mut client, &format!("{joined_text} '123'")).await?;
        let bound = bind_text(&mut client, &format!("{joined_text} $1"), "123").await?;
        assert_eq!(quoted.column(), ["123", "123"]);
        assert_eq!(bound.rows, [b"\0\x01\0\0\0\x03123".as_slice(); 2]);
        let union = bind_text(&mut client,
            "SELECT label FROM Labels WHERE active = $1 UNION ALL SELECT label FROM Flags WHERE active = $1",
            "true").await?;
        let joined = bind_text(
            &mut client,
            "SELECT b.label FROM Labels a INNER JOIN Flags b ON a.bucket = b.bucket \
             WHERE a.active = $1 AND b.active = $1",
            "true",
        )
        .await?;
        bind_text(
            &mut client,
            "INSERT INTO Flags (bucket, active, label) VALUES ('x', $1, 'unexpected') \
             ON CONFLICT (active) DO UPDATE SET label = '+15551234567'",
            "true",
        )
        .await?;
        let updated = bind_text(
            &mut client,
            "SELECT label FROM Flags WHERE active = true AND label = $1",
            "+15551234567",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Flags (bucket, label) VALUES ('x', 'missing')",
        )
        .await?;
        let non_null = bind_text(
            &mut client,
            "SELECT b.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE b.active <> $1",
            "true",
        )
        .await?;
        assert_eq!(non_null.rows, [b"\0\x01\0\0\0\x05other".as_slice()]);
        for predicate in [
            "NOT (b.active <> $1)",
            "NOT (b.active <> $1 OR b.active = false)",
        ] {
            let query = format!(
                "SELECT b.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE {predicate}"
            );
            let matching = bind_text(&mut client, &query, "true").await?;
            assert_eq!(matching.rows, updated.rows, "{predicate}");
        }
        sql(&mut client, "CREATE TABLE EmptyLabels (bucket TEXT)").await?;
        for source in ["Labels", "EmptyLabels"] {
            let bad = format!(
                "SELECT b.label FROM {source} a INNER JOIN Flags b ON a.bucket = b.bucket WHERE b.nosuch = 'x'"
            );
            let Err(WireError::Server(body)) = sql(&mut client, &bad).await else {
                panic!("a rejected joined predicate must not return empty rows");
            };
            assert_server_error(&body, "42703", r#"column "b.nosuch" does not exist"#, &bad);
        }
        Ok((union, joined, updated))
    }
}

async fn bind_text(client: &mut TcpStream, query: &str, text: &str) -> Result<Reply, WireError> {
    let mut parse = vec![0];
    parse.extend_from_slice(query.as_bytes());
    parse.extend_from_slice(b"\0\0\x01\0\0\0\x19");
    send(client, b'P', &parse).await?;
    bind_portal(client, "", Some(text)).await?;
    execute_portal(client).await
}

async fn bind_portal(
    client: &mut TcpStream,
    statement: &str,
    value: Option<&str>,
) -> Result<(), WireError> {
    let mut bind = Vec::with_capacity(12 + statement.len() + value.map_or(0, str::len));
    bind.push(0);
    bind.extend_from_slice(statement.as_bytes());
    bind.extend_from_slice(b"\0\0\0\0\x01");
    if let Some(text) = value {
        bind.extend_from_slice(&(text.len() as u32).to_be_bytes());
        bind.extend_from_slice(text.as_bytes());
    } else {
        bind.extend_from_slice(&(-1_i32).to_be_bytes());
    }
    bind.extend_from_slice(b"\0\0");
    send(client, b'B', &bind).await
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.parameters")]
fn prepared_values_follow_the_column() {
    testo::action::execute::<State, Typed, Typed>(State::default(), &[ActionInstance::Sync(Typed)]);
}

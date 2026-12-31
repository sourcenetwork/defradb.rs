use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_server_error, prepared::send_requests, read_rows, run_session, sql, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct Regclass;

impl Action for Regclass {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let (unknown, known) = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert!(unknown.is_empty());
        for (input, keys) in known {
            assert_eq!(keys, ["code"], "{input}");
        }
    }
}

impl Session for Regclass {
    type Output = (Vec<String>, Vec<(&'static str, Vec<String>)>);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(&mut client, "CREATE TABLE Stores (code TEXT PRIMARY KEY)").await?;
        let keys = |table: &str| {
            format!(
                "SELECT a.attname FROM pg_catalog.pg_index i \
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid \
                 AND a.attnum = ANY(i.indkey) \
                 WHERE i.indrelid = {table}::ReGcLaSs AND i.indisprimary"
            )
        };
        let unknown = sql(&mut client, &keys("'K'")).await?;
        let operands = [
            "'Stores'",
            "'Stores' /* ::regclass */ ",
            "'Stores' -- ::regclass\n ",
            "('Stores')",
            "E'Stores'",
            "N'Stores'",
            "'Stores'::text",
            "'Stores' :: text ",
            "'Stores':: text",
            "CAST('Stores' AS text)",
            "'Stores'::varchar",
            "'Stores'::pg_catalog.text",
            "'Stores'::name",
            "'Stores'::bpchar",
            "'Stores'::varchar(10)",
            "'Stores'::character varying",
            "'Stores'::character",
            "'Stores'::char",
            "'Stores'::character(10)",
            "'Stores'::char varying(10)",
        ];
        let reversed = "WHERE i.indisprimary AND ('Stores')::ReGcLaSs = i.indrelid";
        let unsupported = [
            "WHERE i.indrelid IS NOT DISTINCT FROM ('Stores')::regclass",
            "WHERE i.indrelid BETWEEN ('Stores')::regclass AND 5",
            "GROUP BY a.attname, i.indrelid HAVING ('Stores')::regclass = i.indrelid",
        ];
        let mut known = Vec::with_capacity(operands.len() + 1);
        for operand in operands {
            known.push((operand, sql(&mut client, &keys(operand)).await?.column()));
        }
        let probe = |predicate: &str| {
            format!(
                "SELECT a.attname FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid \
             AND a.attnum = ANY(i.indkey) {predicate}"
            )
        };
        for predicate in unsupported {
            let Err(WireError::Server(body)) = sql(&mut client, &probe(predicate)).await else {
                panic!("expected a catalog refusal for {predicate}");
            };
            assert_server_error(
                &body,
                "0A000",
                "this catalog operation is not supported over the Postgres wire protocol",
                predicate,
            );
        }
        known.push((reversed, sql(&mut client, &probe(reversed)).await?.column()));
        Ok((unknown.column(), known))
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.regclass")]
fn a_unicode_table_literal_keeps_the_catalog_session_usable() {
    testo::action::execute::<State, Regclass, Regclass>(
        State::default(),
        &[ActionInstance::Sync(Regclass)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct QuotedRegclass;

impl Action for QuotedRegclass {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for QuotedRegclass {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE todo (session_id TEXT, position INT, PRIMARY KEY (session_id, position))",
        )
        .await?;
        sql(
            &mut client,
            r#"CREATE TABLE "TodoItem" (code TEXT PRIMARY KEY)"#,
        )
        .await?;

        let query = "SELECT a.attname FROM pg_catalog.pg_index i \
                     JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid \
                     AND a.attnum = ANY(i.indkey) \
                     WHERE i.indrelid = $1::regclass AND i.indisprimary";
        let keys = ["session_id", "position"];
        let cases: &[(&str, &[&str])] = &[
            ("'todo'", &keys),
            (r#"'"todo"'"#, &keys),
            (r#"'public."todo"'"#, &keys),
            (r#"'"public"."todo"'"#, &keys),
            (r#"'"other"."todo"'"#, &[]),
            (r#"'"PUBLIC"."todo"'"#, &[]),
            (r#"'"public.todo"'"#, &[]),
            (r#"'public."todo".extra'"#, &[]),
            (r#"'"todoitem"'"#, &[]),
            (r#"'"TodoItem"'"#, &["code"]),
        ];
        for &(operand, expected) in cases {
            let result = sql(&mut client, &query.replace("$1", operand)).await?;
            assert_eq!(result.column(), expected, "{operand}");
        }

        let parse = format!("\0{query}\0\0\x01\0\0\0\x19");
        send_requests(
            &mut client,
            &[
                (b'P', parse.as_bytes()),
                (b'B', b"\0\0\0\0\0\x01\0\0\0\x0f\"public\".\"todo\"\0\0"),
                (b'E', b"\0\0\0\0\0"),
                (b'S', b""),
            ],
        )
        .await?;
        assert_eq!(read_rows(&mut client).await?.column(), keys);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.regclass.quoted")]
fn quoted_relation_names_find_the_same_primary_key() {
    testo::action::execute::<State, QuotedRegclass, QuotedRegclass>(
        State::default(),
        &[ActionInstance::Sync(QuotedRegclass)],
    );
}

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_server_error, bind_portal, describe_and_execute, execute_portal, read_message,
    read_reply, run_session, send, sql, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct DiscoveryNames;

impl Action for DiscoveryNames {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let [user, tables, columns, excluded, enums, schema, ordinary, quoted, arrays] = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert_eq!(user.column(), ["row-one"]);
        assert_eq!(tables.column(), ["tables"]);
        assert_eq!(columns.column(), ["id"]);
        assert!(excluded.rows.is_empty());
        assert!(enums.rows.is_empty());
        assert_eq!(schema.column(), ["public"]);
        assert_eq!(ordinary.column(), ["current_schema()"]);
        assert_eq!(quoted.column(), ["TABLE PG_CATALOG.users"]);
        let [row] = arrays.rows.as_slice() else {
            panic!("expected one array bootstrap row, got {:?}", arrays.rows);
        };
        assert_eq!(row.len(), 2);
        assert_eq!(row[0].as_deref(), Some("16"));
    }
}

impl Session for DiscoveryNames {
    type Output = [super::super::QueryOutput; 9];

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(&mut client, "CREATE TABLE tables (id TEXT)").await?;
        sql(&mut client, "INSERT INTO tables (id) VALUES ('row-one')").await?;
        let user = sql(&mut client, "SELECT id FROM tables").await?;
        let tables = sql(
            &mut client,
            "SELECT ((table_name)) FROM information_schema.tables \
             WHERE table_schema IN (('public')) AND table_name = 'tables'",
        )
        .await?;
        let columns = sql(
            &mut client,
            "SELECT (c.column_name) AS field FROM information_schema.columns c \
             WHERE c.table_name = 'tables' AND c.column_name = 'id'",
        )
        .await?;
        let excluded = sql(
            &mut client,
            "SELECT table_name FROM information_schema.tables WHERE table_schema NOT IN (('public'))",
        )
        .await?;
        let enums = sql(
            &mut client,
            "SELECT e.enumlabel FROM pg_type t JOIN pg_enum e ON t.oid = e.enumtypid \
             JOIN pg_namespace n ON n.oid = ((t.typnamespace))",
        )
        .await?;
        let schema = sql(&mut client, "SELECT current_schema()").await?;
        let ordinary = sql(
            &mut client,
            "SELECT 'current_schema()' AS current_schema /* current_schema() */ \
             WHERE EXISTS (TABLE public.tables)",
        )
        .await?;
        let quoted = sql(
            &mut client,
            "SELECT 'TABLE PG_CATALOG.users' WHERE EXISTS (TABLE \"PG_CATALOG\".tables)",
        )
        .await?;
        let bootstrap = |left: &str, right: &str, qualify: &str| {
            format!(
                "SELECT b.oid, b.typarray FROM pg_catalog.pg_type {left} \
                 LEFT JOIN pg_catalog.pg_type {right} ON b.oid = a.typelem \
                 WHERE a.typcategory = 'A' GROUP BY b.oid, b.typarray {qualify} \
                 ORDER BY b.oid LIMIT 1"
            )
        };
        let arrays = sql(&mut client, &bootstrap("a", "b", "")).await?;
        for query in [
            "DROP TABLE pg_catalog.pg_type",
            "DROP TABLE public.users, pg_catalog.snapshot",
            "SELECT 1 INTO pg_catalog.snapshot",
            "TABLE PG_CATALOG.users",
            "TABLE PG_TYPE",
            "SELECT 1 WHERE EXISTS (TABLE PG_CATALOG.users)",
            "SELECT 1 WHERE EXISTS (TABLE PG_TYPE)",
            "SELECT 1 WHERE EXISTS (WITH c AS (SELECT 1) TABLE pg_type)",
            "SELECT TOP 0 typname FROM pg_catalog.pg_type",
            "SELECT typname FROM pg_catalog.pg_type WITH (NOLOCK)",
            "SELECT c.relname FROM pg_class c GLOBAL JOIN pg_namespace n ON c.relnamespace = n.oid",
            "SELECT oid FROM pg_catalog.pg_type WINDOW w AS (ORDER BY oid)",
            "SELECT 1 WHERE current_schema() <> 'public'",
            "SELECT 1, pg_catalog.current_schema()",
            "SELECT current_schema(1)",
            "SELECT 1 WHERE EXISTS (TABLE pg_catalog.pg_type)",
            "SELECT 1 WHERE EXISTS (SELECT 1 UNION ALL TABLE information_schema.tables)",
            "SELECT typname FROM pg_catalog.pg_type QUALIFY false",
            "SELECT typname FROM pg_catalog.pg_type TABLESAMPLE SYSTEM (0)",
            "SELECT oid FROM pg_catalog.pg_type WITH ORDINALITY",
            &bootstrap("a", "b", "QUALIFY false"),
            &bootstrap("a", "b", "").replacen("SELECT ", "SELECT TOP 0 ", 1),
            &bootstrap("a WITH (NOLOCK)", "b", ""),
            &bootstrap("a", "b WITH (NOLOCK)", ""),
            &bootstrap("a GLOBAL", "b", ""),
            &bootstrap("a TABLESAMPLE SYSTEM (0)", "b", ""),
            &bootstrap("a", "b TABLESAMPLE SYSTEM (0)", ""),
            &bootstrap("WITH ORDINALITY a", "b", ""),
            &bootstrap("a", "WITH ORDINALITY b", ""),
        ] {
            let response = sql(&mut client, query).await;
            let Err(WireError::Server(body)) = response else {
                panic!("{query}: expected a catalog refusal, got {response:?}");
            };
            assert_server_error(
                &body,
                "0A000",
                "this catalog operation is not supported over the Postgres wire protocol",
                query,
            );
        }
        sql(&mut client, "DROP TABLE IF EXISTS public.users").await?;
        Ok([
            user, tables, columns, excluded, enums, schema, ordinary, quoted, arrays,
        ])
    }
}

#[test]
#[mantra_macros::req_test(
    "defra.pg_compat.catalog.routing",
    "defra.pg_compat.catalog.projection"
)]
fn catalog_routing_distinguishes_user_tables_from_discovery() {
    testo::action::execute::<State, DiscoveryNames, DiscoveryNames>(
        State::default(),
        &[ActionInstance::Sync(DiscoveryNames)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
enum PreparedWindows {
    Bounds,
    RelationName,
}

impl Action for PreparedWindows {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for PreparedWindows {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        if matches!(self, Self::RelationName) {
            return numeric_relation(&mut client).await;
        }
        send(&mut client, b'Q', b"SELECT * FROM pg_catalog.pg_type\0").await?;
        let all = read_reply(&mut client).await?;
        all.assert_columns(&["oid", "typname"]);
        assert!(all.rows.len() > 1);
        for (clause, one) in [("LIMIT", &all.rows[..1]), ("OFFSET", &all.rows[1..])] {
            for operand in ["$1", "+$1", "((+(($1))))"] {
                let query = format!("SELECT * FROM pg_catalog.pg_type {clause} {operand}");
                let parse = format!("\0{query}\0\0\x01\0\0\0\x19");
                send(&mut client, b'P', parse.as_bytes()).await?;
                for (value, expected) in [
                    (None, all.rows.as_slice()),
                    (Some("1"), one),
                    (Some("+1"), one),
                ] {
                    bind_portal(&mut client, "", value).await?;
                    send(&mut client, b'D', b"P\0").await?;
                    let portal = execute_portal(&mut client).await?;
                    assert_eq!(portal.description, all.description, "{query}: {value:?}");
                    assert_eq!(portal.rows, expected, "{query}: {value:?}");
                }
                bind_portal(&mut client, "", Some("-1")).await?;
                send(&mut client, b'D', b"P\0").await?;
                send(&mut client, b'E', b"\0\0\0\0\0").await?;
                send(&mut client, b'S', b"").await?;
                let mut message = Vec::new();
                assert_eq!(
                    read_message(&mut client, &mut message).await?,
                    b'2',
                    "{query}: BindComplete"
                );
                assert_eq!(
                    read_message(&mut client, &mut message).await?,
                    b'n',
                    "{query}: NoData"
                );
                let Err(WireError::Server(body)) = read_reply(&mut client).await else {
                    panic!("{query}: expected Execute to reject -1");
                };
                assert_server_error(
                    &body,
                    "0A000",
                    "this catalog operation is not supported over the Postgres wire protocol",
                    &query,
                );
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.prepared")]
fn prepared_catalog_windows_preserve_null_under_unary_plus() {
    testo::action::execute::<State, PreparedWindows, PreparedWindows>(
        State::default(),
        &[ActionInstance::Sync(PreparedWindows::Bounds)],
    );
}

async fn numeric_relation(client: &mut TcpStream) -> Result<(), WireError> {
    // A digits-only name is not a valid collection identifier in SDL.
    sql(client, r#"CREATE TABLE "NaN" (id TEXT PRIMARY KEY)"#).await?;
    let query = "SELECT a.attname FROM pg_catalog.pg_index i \
                 JOIN pg_catalog.pg_attribute a \
                 ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
                 WHERE i.indrelid = $1::regclass AND i.indisprimary";
    assert!(sql(client, &query.replace("$1", "'123'"))
        .await?
        .rows
        .is_empty());
    let literal = query.replace("$1", "'NaN'");
    send(client, b'Q', format!("{literal}\0").as_bytes()).await?;
    let expected = read_reply(client).await?;
    expected.assert_columns(&["attname"]);
    assert_eq!(expected.rows, [b"\0\x01\0\0\0\x02id".as_slice()]);
    for operand in [
        "$1::regclass",
        "(($1)::text)::REGCLASS",
        "CAST($1 AS regclass)",
    ] {
        let sql = query.replace("$1::regclass", operand);
        let parse = format!("\0{sql}\0\0\x01\0\0\0\x19");
        send(client, b'P', parse.as_bytes()).await?;
        send(client, b'D', b"S\0").await?;
        send(client, b'S', b"").await?;
        let statement = read_reply(client).await?;
        assert_eq!(statement.description, expected.description, "{operand}");
        let missing = describe_and_execute(client, "", "123").await?;
        assert_eq!(missing.description, expected.description, "{operand}");
        assert!(missing.rows.is_empty(), "{operand}");
        let reply = describe_and_execute(client, "", "NaN").await?;
        assert_eq!(reply.description, expected.description, "{operand}");
        assert_eq!(reply.rows, expected.rows, "{operand}");
    }
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.prepared")]
fn prepared_regclass_keeps_numeric_names() {
    testo::action::execute::<State, PreparedWindows, PreparedWindows>(
        State::default(),
        &[ActionInstance::Sync(PreparedWindows::RelationName)],
    );
}

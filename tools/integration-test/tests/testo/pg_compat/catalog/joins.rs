use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::super::{send_query, text_field};
use super::{
    assert_server_error, bind_portal, describe_portal, execute_portal, read_reply, run_session,
    send, sql, Reply, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct JoinKeys;

impl Action for JoinKeys {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for JoinKeys {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for query in [
            "CREATE TABLE Parents (id INTEGER, code TEXT, label TEXT, stamp TIMESTAMP WITH TIME ZONE)",
            "CREATE TABLE Children (pid INTEGER, code TEXT, label TEXT, note TEXT, flag TEXT, stamp TIMESTAMP WITH TIME ZONE)",
            r#"INSERT INTO Parents (id, code, label, stamp) VALUES (1, 'a"b\c', 'parent', '2025-01-01T00:00:00Z'), (2, 'other', 'unmatched', '2025-02-01T00:00:00Z')"#,
            r#"INSERT INTO Children (pid, code, label, flag, stamp) VALUES (1, 'a"b\c', 'child', 'yes', '2024-12-31T19:00:00-05:00'), (3, '1', 'text', 'yes', '2025-01-01T00:00:00-05:00')"#,
        ] {
            sql(&mut client, query).await?;
        }
        for on in [
            "a.id = b.pid",
            "(b.pid = (a.id))",
            "pid = id",
            "b.code = a.code",
            "a.stamp = b.stamp",
        ] {
            let query = format!("SELECT b.label FROM Parents a JOIN Children b ON {on}");
            assert_eq!(
                sql(&mut client, &query).await?.column(),
                ["child"],
                "{query}"
            );
        }
        let public = "SELECT b.label FROM public.Parents a JOIN public.Children b ON a.id = b.pid";
        assert_eq!(sql(&mut client, public).await?.column(), ["child"]);
        let qualified = "SELECT public.b.label FROM Parents a JOIN Children b \
                         ON public.a.id = public.b.pid WHERE public.b.flag = 'yes'";
        assert_eq!(sql(&mut client, qualified).await?.column(), ["child"]);

        let left = "SELECT b.label FROM Parents a LEFT JOIN Children b ON b.pid = a.id";
        for predicate in [
            "b.note IS NULL AND b.flag = 'yes'",
            "b.flag = 'yes' AND b.note IS NULL",
        ] {
            let query = format!("{left} WHERE {predicate}");
            assert_eq!(
                sql(&mut client, &query).await?.column(),
                ["child"],
                "{query}"
            );
        }

        sql(
            &mut client,
            "INSERT INTO Children (pid, label, note) VALUES (1, 'annotated', 'present')",
        )
        .await?;
        for predicate in ["b.note IS NOT NULL", "NOT (b.note IS NULL)"] {
            let query = format!("{left} WHERE {predicate}");
            assert_eq!(
                sql(&mut client, &query).await?.column(),
                ["annotated"],
                "{query}"
            );
        }

        sql(
            &mut client,
            "INSERT INTO Parents (id, code, label) VALUES (1, 'sibling', 'second')",
        )
        .await?;
        let repeated = "SELECT a.label AS parent, b.label AS child \
                        FROM Parents a JOIN Parents b ON a.id = b.id";
        send_query(&mut client, repeated).await?;
        let reply = read_reply(&mut client).await?;
        reply.assert_columns(&["parent", "child"]);
        let mut labels: Vec<_> = reply
            .rows
            .iter()
            .map(|row| {
                assert_eq!(row[..2], 2u16.to_be_bytes());
                let mut fields = &row[2..];
                let pair = [text_field(&mut fields), text_field(&mut fields)];
                assert!(fields.is_empty());
                pair
            })
            .collect();
        labels.sort_unstable();
        assert_eq!(
            labels,
            [
                ["parent", "parent"],
                ["parent", "second"],
                ["second", "parent"],
                ["second", "second"],
                ["unmatched", "unmatched"],
            ]
        );

        let filtered = "SELECT b.label FROM Parents a JOIN Parents b ON a.id = b.id \
                        WHERE a.label = 'parent' AND b.code = 'sibling'";
        assert_eq!(sql(&mut client, filtered).await?.column(), ["second"]);
        let both =
            "SELECT a.label FROM Parents a JOIN Children b ON a.id = b.pid WHERE b.flag = 'yes'";
        for (query, expected) in [
            (format!("({both}) LIMIT 1"), 1),
            (format!("({both}) LIMIT 0"), 0),
            (format!("({both}) OFFSET 2"), 0),
            (format!("(({both} LIMIT 1) OFFSET 1) LIMIT 2"), 0),
            (
                "(SELECT a.label FROM Parents a JOIN Children b ON a.id = b.pid) LIMIT 1".into(),
                1,
            ),
        ] {
            assert_eq!(
                sql(&mut client, &query).await?.rows.len(),
                expected,
                "{query}"
            );
        }

        const KEYS: &str =
            "unsupported SQL: JOIN ON requires equality between keys of the new and a prior input";
        for (query, code, message) in [
            (
                "SELECT b.label FROM absent.Parents a JOIN Children b ON a.id = b.pid",
                "42P01",
                r#"relation "absent.Parents" does not exist"#,
            ),
            (
                "SELECT b.label FROM Parents a JOIN absent.Children b ON a.id = b.pid",
                "42P01",
                r#"relation "absent.Children" does not exist"#,
            ),
            (
                "SELECT DISTINCT b.label FROM Parents a JOIN Children b ON a.id = b.pid",
                "42601",
                "unsupported SQL: DISTINCT on a JOIN is not supported",
            ),
            (
                "SELECT b.label FROM Parents a JOIN Children b ON a.id = b.pid, Parents c",
                "42601",
                "unsupported SQL: exactly one FROM table is required",
            ),
            (
                "SELECT b.label FROM Parents a JOIN Children b ON a.id = b.code",
                "42883",
                "operator does not exist: bigint = text",
            ),
            (
                "SELECT a.label FROM Parents a JOIN Children a ON a.id = a.pid",
                "42712",
                r#"table name "a" specified more than once"#,
            ),
            (
                "SELECT a.label FROM Parents a JOIN Children b ON b.pid = b.pid",
                "42601",
                KEYS,
            ),
            (
                "SELECT a.label FROM Parents a JOIN Children b ON code = b.code",
                "42702",
                r#"column reference "code" is ambiguous"#,
            ),
            (
                "SELECT a.label FROM Parents a JOIN Children b ON a.id <> b.pid",
                "42601",
                "unsupported SQL: only simple ON conditions supported",
            ),
            (
                "SELECT a.label FROM Parents a LEFT JOIN Children b ON a.id = b.pid WHERE b.note IS NULL",
                "42601",
                "unsupported SQL: LEFT JOIN null tests require post-join filtering",
            ),
        ] {
            let Err(WireError::Server(body)) = sql(&mut client, query).await else {
                panic!("expected refusal: {query}");
            };
            assert_server_error(&body, code, message, query);
        }

        let bad_filter = "SELECT b.label FROM Parents a JOIN Children b ON a.id = b.pid \
                          WHERE b.nosuch = 'x'";
        for suffix in ["", " LIMIT 0"] {
            let query = format!("{bad_filter}{suffix}");
            let Err(WireError::Server(body)) = sql(&mut client, &query).await else {
                panic!("expected unknown column: {query}");
            };
            assert_server_error(
                &body,
                "42703",
                r#"column "b.nosuch" does not exist"#,
                &query,
            );
        }

        sql(&mut client, "CREATE TABLE EmptyParents (id INTEGER)").await?;
        let bad = "SELECT b.label FROM EmptyParents a JOIN Children b ON a.id = b.nosuch";
        let Err(WireError::Server(body)) = sql(&mut client, bad).await else {
            panic!("empty input must not hide a bad join key");
        };
        assert_server_error(&body, "42703", r#"column "b.nosuch" does not exist"#, bad);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.joins")]
fn join_keys_follow_their_inputs() {
    testo::action::execute::<State, JoinKeys, JoinKeys>(
        State::default(),
        &[ActionInstance::Sync(JoinKeys)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct JoinBinding;

impl Action for JoinBinding {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

async fn describe(client: &mut TcpStream, query: &str) -> Result<Reply, WireError> {
    send(client, b'P', format!("\0{query}\0\0\0").as_bytes()).await?;
    send(client, b'D', b"S\0").await?;
    send(client, b'S', b"").await?;
    read_reply(client).await
}

async fn execute(client: &mut TcpStream) -> Result<Reply, WireError> {
    // Bind the unnamed statement without parameters, independently of Describe.
    send(client, b'B', &[0; 8]).await?;
    execute_portal(client).await
}

async fn describe_bound_join(client: &mut TcpStream) -> Result<Reply, WireError> {
    send(client, b'B', &[0; 8]).await?;
    send(client, b'D', b"P\0").await?;
    send(client, b'S', b"").await?;
    read_reply(client).await
}

async fn refused(
    client: &mut TcpStream,
    query: &str,
    code: &str,
    message: &str,
) -> Result<(), WireError> {
    for (phase, reply) in [
        ("Describe", describe(client, query).await),
        ("Portal Describe", describe_bound_join(client).await),
        ("Execute", execute(client).await),
    ] {
        match reply {
            Err(WireError::Server(body)) => {
                assert_server_error(&body, code, message, &format!("{phase}: {query}"));
            }
            Err(error) => return Err(error),
            Ok(_) => panic!("{phase} accepted {query}"),
        }
    }
    Ok(())
}

impl Session for JoinBinding {
    type Output = ();

    // SQL DDL cannot declare a DefraDB array. This right-hand field has no scalar hint.
    const SCHEMA: Option<&'static str> = Some(
        "type Labels { bucket: String label: String ordinal: Int tags: String }
         type Flags { bucket: String label: String note: String tags: [String] active: Boolean }",
    );

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for query in [
            "INSERT INTO Labels (bucket, label) VALUES ('x', 'left')",
            "INSERT INTO Flags (bucket, label, note, active) VALUES ('x', 'right', 'n', true)",
        ] {
            sql(&mut client, query).await?;
        }
        for query in [
            "SELECT public.Flags.label FROM Labels JOIN Flags \
             ON public.Labels.bucket = public.Flags.bucket WHERE public.Flags.note = 'n'",
            "SELECT Labels.label FROM Labels a JOIN Flags Labels \
             ON a.bucket = Labels.bucket WHERE Labels.label = 'right' AND note = 'n'",
            r#"SELECT public.b.label FROM Labels AS "absent.b" JOIN Flags b
               ON "absent.b".bucket = public.b.bucket WHERE "absent.b".label = 'left' AND public.b.note = 'n'"#,
        ] {
            describe(&mut client, query)
                .await?
                .assert_columns(&["label"]);
            describe_bound_join(&mut client)
                .await?
                .assert_columns(&["label"]);
            let reply = execute(&mut client).await?;
            assert_eq!(reply.rows, [b"\0\x01\0\0\0\x05right".as_slice()], "{query}");
        }

        const SUBQUERY: &str = "unsupported SQL: subquery in JOIN predicate";
        const OUTER: &str = r#"column "b.nosuch" does not exist"#;
        const VALUE: &str = "unsupported SQL: unsupported value expression: b.bucket";
        const WINDOW: &str = "unsupported SQL: unsupported LIMIT/OFFSET expression: -1";
        const ABSENT: &str = r#"missing FROM-clause entry for table "absent.b""#;
        const ABSENT_WILDCARD: &str = r#"relation "absent.b" does not exist"#;
        const AMBIGUOUS: &str = r#"column reference "tags" is ambiguous"#;
        for (query, code, message) in [
            (
                "SELECT a.bucket, COUNT(*) FROM Labels c, Labels a JOIN Flags b ON a.bucket = b.bucket GROUP BY a.bucket HAVING COUNT(*) = 1",
                "42601",
                "unsupported SQL: exactly one FROM table is required",
            ),
            (
                "SELECT b.label FROM Labels a JOIN Flags b ON absent.a.bucket = b.bucket",
                "42P01",
                r#"missing FROM-clause entry for table "absent.a""#,
            ),
            (
                "SELECT absent.b.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket",
                "42P01",
                ABSENT,
            ),
            (
                "SELECT absent.b.* FROM Labels a JOIN Flags b ON a.bucket = b.bucket",
                "42P01",
                ABSENT_WILDCARD,
            ),
            (
                "SELECT b.label FROM Labels a JOIN Flags b ON a.bucket = absent.b.bucket",
                "42P01",
                ABSENT,
            ),
            (
                "SELECT b.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE absent.b.note = 'n'",
                "42P01",
                ABSENT,
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags Labels ON a.bucket = Labels.bucket WHERE Labels.ordinal = 1",
                "42703",
                r#"column "labels.ordinal" does not exist"#,
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.tags = b.tags",
                "42883",
                "operator does not exist: text = jsonb",
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON b.tags = a.tags",
                "42883",
                "operator does not exist: jsonb = text",
            ),
            (
                "SELECT a.label FROM Flags a JOIN Flags b ON a.tags = b.tags",
                "0A000",
                "JOIN ON does not support jsonb equality",
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE tags = 'x' LIMIT 0",
                "42702",
                AMBIGUOUS,
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.tags = b.tags WHERE tags = 'x'",
                "42702",
                AMBIGUOUS,
            ),
            (
                "SELECT a.label FROM Labels a LEFT JOIN Flags b ON a.ordinal = b.bucket WHERE b.note IS NULL",
                "42601",
                "unsupported SQL: LEFT JOIN null tests require post-join filtering",
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE a.label = 'left' OR b.note = 'n'",
                "42601",
                "unsupported SQL: JOIN predicate must identify one input",
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE b.note = (SELECT title FROM Books)",
                "42601",
                SUBQUERY,
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE EXISTS (SELECT title FROM Books)",
                "42601",
                SUBQUERY,
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE b.note IN (SELECT title FROM Books)",
                "42601",
                SUBQUERY,
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE b.note = ARRAY(SELECT title FROM Books)",
                "42601",
                SUBQUERY,
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE b.note = ARRAY(SELECT bucket FROM Books)",
                "42601",
                SUBQUERY,
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE b.nosuch = ARRAY(SELECT title FROM Books)",
                "42703",
                OUTER,
            ),
            (
                "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE b.nosuch IN (SELECT title FROM Books)",
                "42703",
                OUTER,
            ),
            (
                "SELECT a.bucket FROM Labels a LEFT JOIN Flags b ON a.ordinal = b.bucket WHERE b.note = b.bucket",
                "42601",
                VALUE,
            ),
            (
                "SELECT a.bucket FROM Labels a LEFT JOIN Flags b ON a.bucket = b.bucket WHERE b.note = b.bucket",
                "42601",
                VALUE,
            ),
            (
                "(SELECT a.bucket FROM Labels a JOIN Flags b ON a.bucket = b.bucket) LIMIT -1",
                "42601",
                WINDOW,
            ),
            (
                "(SELECT a.bucket FROM absent.Labels a JOIN Flags b ON a.bucket = b.bucket) LIMIT -1",
                "42601",
                WINDOW,
            ),
            (
                "(SELECT a.bucket FROM Labels a JOIN Flags b ON a.bucket = b.bucket) OFFSET -1",
                "42601",
                WINDOW,
            ),
        ] {
            refused(&mut client, query, code, message).await?;
        }

        let dotted = r#"FROM Flags AS "absent.b" JOIN Flags b ON "absent.b".bucket = b.bucket"#;
        for query in [
            format!("SELECT absent.b.label {dotted}"),
            format!("SELECT b.label {dotted} WHERE absent.b.note = 'n'"),
            r#"SELECT b.label FROM Flags AS "absent.b" JOIN Flags b ON absent.b.bucket = b.bucket"#
                .into(),
        ] {
            refused(&mut client, &query, "42P01", ABSENT).await?;
        }
        refused(
            &mut client,
            &format!("SELECT absent.b.* {dotted}"),
            "42P01",
            ABSENT_WILDCARD,
        )
        .await?;
        for suffix in ["", " LIMIT 0"] {
            let query = format!(
                "SELECT b.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE b.active LIKE 't%'{suffix}"
            );
            refused(
                &mut client,
                &query,
                "42883",
                "operator does not exist: boolean LIKE text",
            )
            .await?;
        }
        refused(
            &mut client,
            "SELECT b.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket WHERE NOT (b.active ILIKE 't%')",
            "42883",
            "operator does not exist: boolean ILIKE text",
        ).await?;

        const ORDER: &str = "unsupported SQL: ORDER BY or FETCH with parenthesized JOIN";
        let joined = "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket";
        describe(
            &mut client,
            &format!("( {joined} WHERE b.note = $1 ) LIMIT $2 OFFSET $3"),
        )
        .await?
        .assert_columns(&["label"]);
        for query in [
            format!("(/* c */ {joined})"),
            format!("(-- c\n {joined})"),
            format!("WITH x AS (SELECT 1 AS one) {joined}"),
            format!("WITH x AS (WITH y AS (VALUES (1)) (SELECT * FROM y) UNION SELECT 2) {joined}"),
        ] {
            describe(&mut client, &query)
                .await?
                .assert_columns(&["label"]);
            describe_bound_join(&mut client)
                .await?
                .assert_columns(&["label"]);
            assert_eq!(execute(&mut client).await?.rows.len(), 1);
        }
        for body in [
            "(UPDATE Labels SET label = 'new' RETURNING label)",
            "(INSERT INTO Labels (label) VALUES ('new') RETURNING label) UNION SELECT 'old'",
            "SELECT 'old' UNION (UPDATE Labels SET label = 'new' RETURNING label)",
            "WITH y AS (UPDATE Labels SET label = 'new' RETURNING label) SELECT 1",
            "SELECT EXISTS (WITH y AS (INSERT INTO Labels (label) VALUES ('new')) SELECT 1)",
            "SELECT 1 UNION SELECT 2 INTO saved",
            "TABLE public.Labels UNION SELECT 1",
        ] {
            refused(
                &mut client,
                &format!("WITH x AS ({body}) {joined}"),
                "42601",
                "unsupported SQL: WITH with JOIN",
            )
            .await?;
        }
        // A leaked INSERT with a NULL bucket would not appear in the JOIN.
        for (query, label) in [
            ("SELECT label FROM Labels", "left"),
            ("SELECT label FROM Flags", "right"),
        ] {
            assert_eq!(sql(&mut client, query).await?.column(), [label], "{query}");
        }
        for window in ["LIMIT", "OFFSET"] {
            let query = format!("( {joined} ) {window} $1");
            describe(&mut client, &query)
                .await?
                .assert_columns(&["label"]);
            describe_portal(&mut client, "", Some("1"))
                .await?
                .assert_columns(&["label"]);
            describe_portal(&mut client, "", None)
                .await?
                .assert_columns(&["label"]);
            bind_portal(&mut client, "", None).await?;
            let reply = execute_portal(&mut client).await?;
            assert_eq!(reply.rows, [b"\0\x01\0\0\0\x04left".as_slice()], "{query}");

            let description = describe_portal(&mut client, "", Some("-1")).await;
            bind_portal(&mut client, "", Some("-1")).await?;
            for reply in [description, execute_portal(&mut client).await] {
                let Err(WireError::Server(body)) = reply else {
                    panic!("accepted {query} with -1");
                };
                assert_server_error(&body, "42601", WINDOW, &query);
            }
        }
        super::assert_invalid_parameter(&mut client, &format!("({joined}) LIMIT $0")).await?;
        for clause in ["ORDER BY a.label DESC", "FETCH FIRST 1 ROW ONLY"] {
            for query in [
                format!("({joined}) {clause}"),
                format!("( {joined} ) {clause}"),
                format!("(/* c */ {joined}) {clause}"),
                format!("(-- c\n {joined}) {clause}"),
                format!("(( {joined} ) {clause}) LIMIT 1"),
                format!("( \n(\t{joined} ) {clause}) LIMIT 1"),
                format!("({joined} {clause}) LIMIT 1"),
                format!("(({joined}) {clause}) LIMIT 1"),
            ] {
                refused(&mut client, &query, "42601", ORDER).await?;
            }
        }
        for query in [
            format!("({joined} WHERE b.note = 'n') ORDER BY 1"),
            format!("({joined} WHERE b.nosuch = 'n') ORDER BY bucket"),
            "(SELECT a.label FROM absent.Labels a JOIN Flags b ON a.bucket = b.bucket) ORDER BY bucket".into(),
        ] {
            refused(&mut client, &query, "42601", ORDER).await?;
        }

        sql(
            &mut client,
            "INSERT INTO Labels (bucket, label) VALUES ('y', 'unmatched')",
        )
        .await?;
        sql(&mut client, "INSERT INTO Flags (bucket, label, note, active) VALUES ('x', 'other', 'n', false), ('x', 'missing', NULL, true)").await?;
        refused(
            &mut client,
            &format!("{joined} FETCH FIRST 1 ROW ONLY"),
            "42601",
            "unsupported SQL: FETCH with JOIN",
        )
        .await?;
        refused(
            &mut client,
            &format!("{joined} GROUP BY ALL"),
            "42601",
            "unsupported SQL: GROUP BY ALL with JOIN",
        )
        .await?;
        let left = "SELECT b.label FROM Labels a LEFT JOIN Flags b ON a.bucket = b.bucket";
        for (query, expected) in [
            (format!("{joined} LIMIT 1"), "left"),
            (format!("{joined} GROUP BY a.label"), "left"),
            (
                format!("{left} WHERE NOT (b.note IS NULL OR b.active = false)"),
                "right",
            ),
        ] {
            describe(&mut client, &query)
                .await?
                .assert_columns(&["label"]);
            describe_bound_join(&mut client)
                .await?
                .assert_columns(&["label"]);
            let reply = execute(&mut client).await?;
            let [row] = reply.rows.as_slice() else {
                panic!("expected exactly one row for {query}");
            };
            assert_eq!(row[..2], 1u16.to_be_bytes());
            assert_eq!(text_field(&mut &row[2..]), expected, "{query}");
        }
        let counted = "SELECT a.label, COUNT(*) AS n FROM Labels a JOIN Flags b \
                       ON a.bucket = b.bucket GROUP BY a.label";
        describe(&mut client, counted)
            .await?
            .assert_columns(&["label", "n"]);
        describe_bound_join(&mut client)
            .await?
            .assert_columns(&["label", "n"]);
        assert_eq!(
            execute(&mut client).await?.rows,
            [b"\0\x02\0\0\0\x04left\0\0\0\x013".as_slice()]
        );
        assert!(
            sql(&mut client, &format!("{joined} GROUP BY a.label OFFSET 1"))
                .await?
                .rows
                .is_empty()
        );
        refused(
            &mut client,
            &format!("{left} WHERE b.note IS NULL OR b.active = false"),
            "42601",
            "unsupported SQL: LEFT JOIN null tests require post-join filtering",
        )
        .await?;
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.joins")]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn join_binding_agrees_on_describe_and_execute() {
    testo::action::execute::<State, JoinBinding, JoinBinding>(
        State::default(),
        &[ActionInstance::Sync(JoinBinding)],
    );
}

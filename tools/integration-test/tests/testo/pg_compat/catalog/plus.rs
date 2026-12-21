use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_server_error, bind_text, run_session, sql, Reply, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct SignedText;

impl Action for SignedText {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let (integer, float, phone, limited, all) = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert_eq!(integer.rows, [b"\0\x01\0\0\0\x03+42".as_slice()]);
        assert_eq!(float.rows, [b"\0\x01\0\0\0\x03+42".as_slice()]);
        assert_eq!(phone.rows, [b"\0\x01\0\0\0\x0c+15551234567".as_slice()]);
        let plus_one = b"\0\x01\0\0\0\x02+1".as_slice();
        assert_eq!(limited.rows, [plus_one]);
        assert_eq!(all.rows, [plus_one, plus_one]);
    }
}

impl Session for SignedText {
    type Output = (Reply, Reply, Reply, Reply, Reply);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        for query in [
            "CREATE TABLE Contacts (n INTEGER, score DOUBLE PRECISION, label TEXT, phone TEXT)",
            "INSERT INTO Contacts (n, score, label, phone) VALUES \
             (42, 42.5, '+42', '+15551234567'), (43, 43.5, '42', '15551234567'), \
             (42, 44.5, '42', '+1'), (43, 45.5, '+42', 'second'), \
             (44, 46.5, 'another', '+1')",
        ] {
            sql(&mut client, query).await?;
        }
        let join = "SELECT b.label FROM Contacts a JOIN Contacts b ON a.phone = b.phone WHERE a.phone = '+15551234567' AND";
        for value in ["42", "+42"] {
            let reply = bind_text(&mut client, &format!("{join} b.n = +$1"), value).await?;
            assert_eq!(reply.rows, [b"\0\x01\0\0\0\x03+42".as_slice()]);
        }
        sql(
            &mut client,
            r#"INSERT INTO Contacts (n, label, phone) VALUES (49, 'a"b', 'quote')"#,
        )
        .await?;
        for op in ["LIKE", "ILIKE", "NOT LIKE", "NOT ILIKE"] {
            let query = format!("{join} b.label {op} '+%'");
            let rows = sql(&mut client, &query).await?.rows;
            assert_eq!(rows.len(), usize::from(!op.starts_with("NOT")), "{query}");
            let quoted = format!(
                r#"SELECT b.label FROM Contacts a JOIN Contacts b ON a.phone = b.phone WHERE a.n = 49 AND b.label {op} 'a"b'"#
            );
            let rows = sql(&mut client, &quoted).await?.column();
            if op.starts_with("NOT") {
                assert!(rows.is_empty(), "{quoted}");
            } else {
                assert_eq!(rows, [r#"a"b"#], "{quoted}");
            }
            for (pattern, reason) in [
                ("'+!_%' ESCAPE '!'", "ESCAPE on LIKE or ILIKE"),
                (r"'a\%'", "ESCAPE on LIKE or ILIKE"),
                (r"'a\b'", "ESCAPE on LIKE or ILIKE"),
                (r"'a\_'", "ESCAPE on LIKE or ILIKE"),
                (r"CAST('a\b' AS TEXT)", "ESCAPE on LIKE or ILIKE"),
                ("'+4_'", "single-character wildcard on LIKE or ILIKE"),
                ("1_0", "single-character wildcard on LIKE or ILIKE"),
                (
                    "CAST(1_0 AS TEXT)",
                    "single-character wildcard on LIKE or ILIKE",
                ),
                ("'1_0'", "single-character wildcard on LIKE or ILIKE"),
            ] {
                let query = format!("{join} b.label {op} {pattern}");
                let Err(WireError::Server(body)) = sql(&mut client, &query).await else {
                    panic!("accepted {query}");
                };
                assert_server_error(
                    &body,
                    "42601",
                    &format!("unsupported SQL: {reason}"),
                    &query,
                );
            }
        }
        sql(
            &mut client,
            "INSERT INTO Contacts (n, phone) VALUES (50, +42), (51, '+42')",
        )
        .await?;
        assert_eq!(
            sql(&mut client, "SELECT phone FROM Contacts WHERE n = 50")
                .await?
                .column(),
            ["42"]
        );
        assert_eq!(
            sql(&mut client, "SELECT phone FROM Contacts WHERE n = 51")
                .await?
                .column(),
            ["+42"]
        );
        sql(
            &mut client,
            "INSERT INTO Contacts (n, score, phone) VALUES (-50, -42.5, '-42')",
        )
        .await?;
        for query in [
            "SELECT phone FROM Contacts WHERE n = - - -50",
            "SELECT phone FROM Contacts WHERE score = - +42.5",
            "SELECT phone FROM Contacts WHERE phone = + -42",
            "SELECT phone FROM Contacts WHERE phone = - +42",
        ] {
            assert_eq!(sql(&mut client, query).await?.column(), ["-42"], "{query}");
        }
        assert_eq!(
            sql(
                &mut client,
                "SELECT phone FROM Contacts WHERE phone = - -42"
            )
            .await?
            .column(),
            ["42"]
        );
        let bound = bind_text(
            &mut client,
            "SELECT phone FROM Contacts WHERE n = (+ -$1)",
            "50",
        )
        .await?;
        assert_eq!(bound.rows, [b"\0\x01\0\0\0\x03-42".as_slice()]);
        for predicate in ["n = (50)", "n = (- -50)"] {
            let query = format!("SELECT phone FROM Contacts WHERE {predicate}");
            assert_eq!(sql(&mut client, &query).await?.column(), ["42"], "{query}");
        }
        for (predicate, value) in [
            ("n = -$1", "-50"),
            ("n = (+ -$1)", "-50"),
            ("phone = (+ -$1)", "-42"),
        ] {
            let query = format!("SELECT phone FROM Contacts WHERE {predicate}");
            let reply = bind_text(&mut client, &query, value).await?;
            assert_eq!(reply.rows, [b"\0\x01\0\0\0\x0242".as_slice()], "{query}");
        }
        bind_text(
            &mut client,
            "DELETE FROM Contacts WHERE n = (- - -$1)",
            "50",
        )
        .await?;
        assert_eq!(
            sql(
                &mut client,
                "SELECT phone FROM Contacts WHERE n IN (-50, 50)"
            )
            .await?
            .column(),
            ["42"]
        );
        sql(&mut client, "DELETE FROM Contacts WHERE n = - -50").await?;
        assert_eq!(
            sql(
                &mut client,
                "SELECT phone FROM Contacts WHERE n IN (50, 51)"
            )
            .await?
            .column(),
            ["+42"]
        );
        // Each occurrence of the same text parameter takes its column's type.
        let integer = bind_text(
            &mut client,
            "SELECT label FROM Contacts WHERE n = $1 AND label = $1",
            "+42",
        )
        .await?;
        let float = bind_text(
            &mut client,
            "SELECT label FROM Contacts WHERE score = $1",
            "+4.25e1",
        )
        .await?;
        let phone = bind_text(
            &mut client,
            "SELECT phone FROM Contacts WHERE phone = $1",
            "+15551234567",
        )
        .await?;
        let limited = bind_text(
            &mut client,
            "SELECT phone FROM Contacts WHERE phone = $1 LIMIT $1",
            "+1",
        )
        .await?;
        let all = bind_text(
            &mut client,
            "SELECT phone FROM Contacts WHERE phone = $1",
            "+1",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Contacts (n, score, label) VALUES (7, 3.5, 'seven')",
        )
        .await?;
        for query in [
            "SELECT label FROM Contacts WHERE n = '007'",
            "SELECT label FROM Contacts WHERE score = '3.50'",
        ] {
            assert_eq!(
                sql(&mut client, query).await?.column(),
                ["seven"],
                "{query}"
            );
        }
        sql(
            &mut client,
            "INSERT INTO Contacts (n, label) VALUES (-9223372036854775808, 'minimum')",
        )
        .await?;
        for operand in [
            "-9223372036854775808",
            "- - -9223372036854775808",
            "- -'-9223372036854775808'",
        ] {
            let query = format!("SELECT label FROM Contacts WHERE n = {operand}");
            assert_eq!(
                sql(&mut client, &query).await?.column(),
                ["minimum"],
                "{query}"
            );
        }
        for (predicate, reason) in [
            ("n = 'Alice'", "invalid integer: Alice"),
            (
                "n = - -9223372036854775808",
                "invalid integer: 9223372036854775808",
            ),
            (
                "n = - -'9223372036854775808'",
                "invalid integer: 9223372036854775808",
            ),
            (
                "n = - -'+9223372036854775808'",
                "invalid integer: +9223372036854775808",
            ),
            (
                "n = '9223372036854775808'",
                "invalid integer: 9223372036854775808",
            ),
            (
                "n = -'-9223372036854775808'",
                "integer overflow negating -9223372036854775808",
            ),
            ("score = 'NaN'", "invalid float: NaN"),
            ("score = '1e999'", "invalid float: 1e999"),
            ("score = 'abc'", "invalid float: abc"),
        ] {
            let query = format!("SELECT label FROM Contacts WHERE {predicate}");
            let Err(WireError::Server(body)) = sql(&mut client, &query).await else {
                panic!("accepted {query}");
            };
            assert_server_error(
                &body,
                "42601",
                &format!("unsupported SQL: {reason}"),
                &query,
            );
        }
        let overflow = "UPDATE Contacts SET label = 'overflow' WHERE n = - -9223372036854775808";
        let Err(WireError::Server(body)) = sql(&mut client, overflow).await else {
            panic!("accepted {overflow}");
        };
        assert_server_error(
            &body,
            "42601",
            "unsupported SQL: invalid integer: 9223372036854775808",
            overflow,
        );
        sql(
            &mut client,
            "UPDATE Contacts SET label = 'updated' WHERE n = -9223372036854775808",
        )
        .await?;
        assert_eq!(
            sql(
                &mut client,
                "SELECT label FROM Contacts WHERE n = -9223372036854775808"
            )
            .await?
            .column(),
            ["updated"]
        );
        assert_eq!(
            sql(&mut client, "SELECT label FROM Contacts WHERE n = 7")
                .await?
                .column(),
            ["seven"]
        );
        sql(
            &mut client,
            "CREATE TABLE Flags (active BOOLEAN, label TEXT)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Flags (active, label) VALUES (true, 'on'), (false, 'off')",
        )
        .await?;
        for (text, expected) in [("TRUE", "on"), ("FaLsE", "off")] {
            let query = format!("SELECT label FROM Flags WHERE active = '{text}'");
            assert_eq!(
                sql(&mut client, &query).await?.column(),
                [expected],
                "{query}"
            );
        }
        Ok((integer, float, phone, limited, all))
    }
}

#[test]
#[mantra_macros::req_test(
    "defra.pg_compat.signed_literals",
    "defra.pg_compat.parameters",
    "defra.pg_compat.cascade.parents"
)]
fn prepared_plus_follows_the_column() {
    testo::action::execute::<State, SignedText, SignedText>(
        State::default(),
        &[ActionInstance::Sync(SignedText)],
    );
}

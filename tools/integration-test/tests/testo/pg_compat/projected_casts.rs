use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_error, prepared::send_requests, read_rows, run_session, send_describe, send_parse, sql,
    Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct Casts;

impl Action for Casts {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for Casts {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Item (seq INTEGER, score DOUBLE PRECISION, exact BIGINT, label TEXT)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Item (seq, score, exact, label) VALUES \
            (1, 1.9, 9007199254740993, 'one'), (2, 2.5, 0, 'two'), (3, -3.5, 0, 'three'), \
            (4, NULL, 0, 'four'), (5, 2147483647.5, 0, 'five'), (6, -2147483648.5, 0, 'six'), \
            (7, -2147483648.6, 0, 'seven'), (8, 9223372036854775808.0, 0, 'eight')",
        )
        .await?;
        let result = sql(&mut client, "SELECT CAST(score AS INTEGER), score, score::double precision AS original, exact::bigint, label::text FROM Item WHERE seq = 1").await?;
        assert_eq!(
            result.fields,
            [
                ("score", 23),
                ("score", 701),
                ("original", 701),
                ("exact", 20),
                ("label", 25)
            ]
            .map(|(name, oid)| (name.to_owned(), oid))
        );
        assert_eq!(
            result.rows,
            [["2", "1.9", "1.9", "9007199254740993", "one"].map(|s| Some(s.to_owned()))]
        );

        let ambiguous = "SELECT score::int AS v, score::bigint AS v FROM Item ORDER BY v";
        assert_error(
            sql(&mut client, ambiguous).await,
            ambiguous,
            "42601",
            "unsupported SQL: ambiguous ORDER BY column: v",
        );
        for query in [
            "SELECT score::int AS v, score::integer AS v FROM Item WHERE seq IN (1, 3) ORDER BY v",
            "SELECT score::int AS v, score::bigint AS v FROM Item i WHERE seq IN (1, 3) ORDER BY i.score",
        ] {
            let result = sql(&mut client, query).await?;
            assert_eq!(
                result.rows,
                [
                    [Some("-4".into()), Some("-4".into())],
                    [Some("2".into()), Some("2".into())],
                ],
                "{query}"
            );
        }

        let query = "SELECT i.score::int4 AS rounded FROM Item i WHERE seq = $1";
        send_describe(&mut client, query).await?;
        let fields = [("rounded".to_owned(), 23)];
        assert_eq!(read_rows(&mut client).await?.fields, fields);
        for (seq, expected) in [
            (b'1', Some("2")),
            (b'2', Some("2")),
            (b'3', Some("-4")),
            (b'4', None),
            (b'6', Some("-2147483648")),
            (b'9', None),
        ] {
            let bind = [0, 0, 0, 0, 0, 1, 0, 0, 0, 1, seq, 0, 0];
            send_requests(
                &mut client,
                &[(b'B', &bind), (b'D', b"P\0"), (b'E', &[0; 5]), (b'S', b"")],
            )
            .await?;
            let result = read_rows(&mut client).await?;
            assert_eq!(result.fields, fields);
            if seq == b'9' {
                assert!(result.rows.is_empty());
            } else {
                assert_eq!(result.rows, [[expected.map(str::to_owned)]]);
            }
        }
        assert_eq!(
            sql(
                &mut client,
                "SELECT DISTINCT score::integer FROM Item WHERE seq < 3"
            )
            .await?
            .column(),
            ["2"]
        );
        let small = sql(
            &mut client,
            "SELECT score::smallint, (score::int)::bigint FROM Item WHERE seq = 3",
        )
        .await?;
        assert_eq!(small.fields, [("score".into(), 21), ("score".into(), 20)]);
        assert_eq!(small.rows, [[Some("-4".into()), Some("-4".into())]]);
        for (query, message) in [
            (
                "SELECT score::integer FROM Item WHERE seq = 5",
                "integer out of range",
            ),
            (
                "SELECT score::integer FROM Item WHERE seq = 7",
                "integer out of range",
            ),
            (
                "SELECT score::bigint FROM Item WHERE seq = 8",
                "bigint out of range",
            ),
            (
                "SELECT (exact::smallint)::bigint FROM Item WHERE seq = 1",
                "smallint out of range",
            ),
        ] {
            assert_error(sql(&mut client, query).await, query, "22003", message);
        }
        for (query, message) in [
            (
                "SELECT label::integer FROM Item WHERE seq = 9",
                "unsupported SQL: unsupported projected column cast",
            ),
            (
                "SELECT score::varchar(2) FROM Item",
                "unsupported SQL: unsupported projected column cast",
            ),
            (
                "SELECT score FROM Item UNION ALL SELECT score::int FROM Item",
                "unsupported SQL: projected cast in set operation",
            ),
        ] {
            assert_error(sql(&mut client, query).await, query, "42601", message);
            send_describe(&mut client, query).await?;
            assert_error(read_rows(&mut client).await, query, "42601", message);
            for request in [(b'D', &b"P\0"[..]), (b'E', &[0; 5][..])] {
                send_parse(&mut client, query).await?;
                send_requests(&mut client, &[(b'B', &[0; 8]), request, (b'S', b"")]).await?;
                assert_error(read_rows(&mut client).await, query, "42601", message);
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.projected_casts")]
fn projected_casts_keep_their_type_and_checked_value() {
    testo::action::execute::<State, Casts, Casts>(State::default(), &[ActionInstance::Sync(Casts)]);
}

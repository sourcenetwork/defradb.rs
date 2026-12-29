use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_error, prepared::send_requests, read_rows, run_session, send_describe, sql, Session,
    WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct LiteralCasts;

impl Action for LiteralCasts {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for LiteralCasts {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for query in [
            "CREATE TABLE Scores (label TEXT, score DOUBLE PRECISION)",
            "INSERT INTO Scores (label, score) VALUES ('raw', 1.9), ('whole', CAST(2 AS INTEGER))",
        ] {
            sql(&mut client, query).await?;
        }
        for query in [
            "SELECT label FROM Scores WHERE score = CAST(1.9 AS INTEGER)",
            "SELECT label FROM Scores WHERE score IN (2, 1.9::int4)",
            "SELECT label FROM Scores WHERE score BETWEEN 0 AND CAST(1.9 AS INTEGER)",
            "UPDATE Scores SET score = CAST(1.9 AS INTEGER) WHERE label = 'whole'",
            "UPDATE Scores SET score = 9 WHERE score = 1.9::int",
            "DELETE FROM Scores WHERE score = CAST(1.9 AS INTEGER)",
            "INSERT INTO Scores (label, score) VALUES ('first', 4), ('second', 1.9::integer)",
            "INSERT INTO Scores (label, score) VALUES ('ok', 4), ('é水'::varchar(1), 2::float8)",
            "UPDATE Scores SET score = 9007199254740993::float8 WHERE label = 'raw'",
            "INSERT INTO Scores (label, score) VALUES ('whole', 3) ON CONFLICT (label) \
             DO UPDATE SET score = CAST(1.9 AS INTEGER)",
        ] {
            assert_error(
                sql(&mut client, query).await,
                query,
                "42601",
                "unsupported SQL: unsupported literal cast",
            );
        }
        for (query, expected) in [
            ("SELECT label FROM Scores WHERE score = 1.9", "raw"),
            (
                "SELECT label FROM Scores WHERE score = CAST(2 AS DOUBLE PRECISION)",
                "whole",
            ),
            ("SELECT label FROM Scores WHERE score = 2::float8", "whole"),
            ("SELECT label FROM Scores WHERE score = 1.9::float8", "raw"),
            (
                "SELECT label FROM Scores WHERE label = 'whole'::varchar(5)",
                "whole",
            ),
            (
                "SELECT label FROM Scores WHERE score = +CAST(2 AS INTEGER)",
                "whole",
            ),
        ] {
            assert_eq!(
                sql(&mut client, query).await?.column(),
                [expected],
                "{query}"
            );
        }
        assert_eq!(
            sql(&mut client, "SELECT label FROM Scores ORDER BY label")
                .await?
                .column(),
            ["raw", "whole"]
        );
        sql(
            &mut client,
            "INSERT INTO Scores (label, score) VALUES ('x'::varchar(10), 3::float8), ('é水'::varchar(2), 4::float8)",
        ).await?;
        assert_eq!(
            sql(
                &mut client,
                "SELECT label FROM Scores WHERE score > 2::float8 ORDER BY score"
            )
            .await?
            .column(),
            ["x", "é水"]
        );
        // A statement has no value to truncate. The portal must validate
        // the actual binding rather than a numeric Describe placeholder.
        let join = "SELECT l.label FROM Scores l JOIN Scores r ON l.label = r.label \
                    WHERE l.label = ($1)::varchar(1)";
        send_describe(&mut client, join).await?;
        let fields = read_rows(&mut client).await?.fields;
        assert_eq!(fields, [("label".to_owned(), 25)]);
        for value in ["x", "whole"] {
            let mut bind = vec![0, 0, 0, 0, 0, 1];
            bind.extend_from_slice(&(value.len() as i32).to_be_bytes());
            bind.extend_from_slice(value.as_bytes());
            bind.extend_from_slice(&[0, 0]);
            send_requests(
                &mut client,
                &[(b'B', &bind), (b'D', b"P\0"), (b'E', &[0; 5]), (b'S', b"")],
            )
            .await?;
            let response = read_rows(&mut client).await;
            if value == "x" {
                let output = response?;
                assert_eq!(output.fields, fields);
                assert_eq!(output.column(), ["x"]);
            } else {
                assert_error(
                    response,
                    join,
                    "42601",
                    "unsupported SQL: unsupported literal cast",
                );
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.literal_casts")]
fn unsupported_casts_leave_scores_unchanged() {
    testo::action::execute::<State, LiteralCasts, LiteralCasts>(
        State::default(),
        &[ActionInstance::Sync(LiteralCasts)],
    );
}

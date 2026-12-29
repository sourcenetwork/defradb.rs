use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Session, WireError};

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

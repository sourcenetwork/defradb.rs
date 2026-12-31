use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct NumericSpelling;

impl Action for NumericSpelling {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.numeric_spelling")]
fn equivalent_numeric_spellings_select_the_same_rows() {
    testo::action::execute::<State, NumericSpelling, NumericSpelling>(
        State::default(),
        &[ActionInstance::Sync(NumericSpelling)],
    );
}

impl Session for NumericSpelling {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Items (label TEXT, n BIGINT, score DOUBLE PRECISION)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Items (label, n, score) VALUES \
            ('02', 2, 2.0), ('2', -2, 1000000000.0), \
            ('even', 9007199254740992, 0.5), ('odd', 9007199254740993, 0.0)",
        )
        .await?;
        for (predicate, expected) in [
            ("n = 02", "02"),
            ("n = 2", "02"),
            ("n = -02", "2"),
            ("n = -2", "2"),
            ("n = 09007199254740993", "odd"),
            ("score = 2e0", "02"),
            ("score = 2.0", "02"),
            ("score = 1e9", "2"),
            ("score = 1000000000.0", "2"),
            ("score = 001.0E+9", "2"),
            ("score = 05e-1", "even"),
            ("score = .5", "even"),
            ("score = 2.", "02"),
            ("score = 000.00", "odd"),
            ("label = '02'", "02"),
        ] {
            let query = format!("SELECT label FROM Items WHERE {predicate}");
            assert_eq!(
                sql(&mut client, &query).await?.column(),
                [expected],
                "{query}"
            );
        }
        sql(&mut client, "UPDATE Items SET score = 03e0 WHERE n = -02").await?;
        sql(&mut client, "DELETE FROM Items WHERE n = 02").await?;
        assert_eq!(
            sql(
                &mut client,
                "SELECT label FROM Items WHERE score IN (2e0, 3e0)"
            )
            .await?
            .column(),
            ["2"]
        );
        Ok(())
    }
}

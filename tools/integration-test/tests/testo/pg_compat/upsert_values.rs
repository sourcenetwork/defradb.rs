use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{run_session, sql, sql_with_tag, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct UpsertValues;

impl Action for UpsertValues {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for UpsertValues {
    type Output = ();

    async fn exchange(self, mut client: TcpStream) -> Result<Self::Output, WireError> {
        sql(&mut client, "CREATE TABLE Stores (city TEXT, label TEXT)").await?;
        sql(
            &mut client,
            "INSERT INTO Stores (city, label) VALUES ('Hull', 'original')",
        )
        .await?;
        let (_, tag) = sql_with_tag(
            &mut client,
            "INSERT INTO Stores (city, label) VALUES ('Hull', 'ignored'), ('Bath', 'third') \
             ON CONFLICT (city) DO UPDATE SET label = 'changed'",
        )
        .await?;
        assert_eq!(tag, b"INSERT 0 2\0", "command count includes both rows");
        assert_eq!(
            sql(&mut client, "SELECT label FROM Stores WHERE city = 'Hull'").await?,
            ["changed"]
        );
        assert_eq!(
            sql(&mut client, "SELECT label FROM Stores WHERE city = 'Bath'").await?,
            ["third"]
        );

        sql(&mut client, "CREATE TABLE Failures (city TEXT, label TEXT)").await?;
        sql(
            &mut client,
            "INSERT INTO Failures (city, label) VALUES ('Leeds', 'original'), \
             ('Hull', 'one'), ('Hull', 'two')",
        )
        .await?;
        sql(&mut client, "BEGIN").await?;
        let refusal = sql(
            &mut client,
            "INSERT INTO Failures (city, label) VALUES ('Leeds', 'changed'), ('Hull', 'third') \
             ON CONFLICT (city) DO UPDATE SET label = 'changed'",
        )
        .await;
        assert!(
            matches!(refusal, Err(WireError::Server(_))),
            "the later duplicate-city row must fail the statement"
        );
        sql(&mut client, "COMMIT").await?;
        assert_eq!(
            sql(
                &mut client,
                "SELECT label FROM Failures WHERE city = 'Leeds'"
            )
            .await?,
            ["original"]
        );
        let mut hull = sql(
            &mut client,
            "SELECT label FROM Failures WHERE city = 'Hull'",
        )
        .await?;
        hull.sort_unstable();
        assert_eq!(hull, ["one", "two"]);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.values")]
fn upsert_handles_every_values_row_and_rolls_back_the_statement_atomically() {
    testo::action::execute::<State, UpsertValues, UpsertValues>(
        State::default(),
        &[ActionInstance::Sync(UpsertValues)],
    );
}

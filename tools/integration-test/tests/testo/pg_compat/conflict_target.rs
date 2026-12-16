use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct ConflictTarget;

impl Action for ConflictTarget {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let (refusal, mut values, mut updated) = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        let Err(WireError::Server(body)) = refusal else {
            panic!("expected a PostgreSQL error for the missing target column");
        };
        let mut fields = body.split(|b| *b == 0);
        assert!(fields.clone().any(|field| field == b"C42601"));
        assert!(fields.any(|field| field
            == b"Munsupported SQL: ON CONFLICT column `branch` is not in the INSERT column list"));
        values.sort_unstable();
        assert_eq!(values, ["first", "second"]);
        updated.sort_unstable();
        assert_eq!(updated, ["changed", "coerced", "first"]);
    }
}

impl Session for ConflictTarget {
    type Output = (Result<Vec<String>, WireError>, Vec<String>, Vec<String>);

    async fn exchange(self, mut client: TcpStream) -> Result<Self::Output, WireError> {
        sql(
            &mut client,
            "CREATE TABLE Stores (city TEXT, branch TEXT, label TEXT)",
        )
        .await?;
        sql(&mut client, "INSERT INTO Stores (city, branch, label) VALUES ('Leeds', 'east', 'first'), ('Leeds', 'west', 'second')").await?;
        let refusal = sql(&mut client, "INSERT INTO Stores (city, label) VALUES ('Leeds', 'third') ON CONFLICT (city, branch) DO UPDATE SET label = 'changed'").await;
        let values = sql(&mut client, "SELECT label FROM Stores").await?;
        sql(&mut client, "INSERT INTO Stores (city, branch, label) VALUES ('Leeds', 'west', 'third') ON CONFLICT (city, branch) DO UPDATE SET label = 'changed'").await?;
        sql(
            &mut client,
            "INSERT INTO Stores (city, branch, label) VALUES ('22', 'east', 'original')",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Stores (city, branch, label) VALUES (22, 'east', 'duplicate') \
             ON CONFLICT (city, branch) DO UPDATE SET label = 'coerced'",
        )
        .await?;
        let updated = sql(&mut client, "SELECT label FROM Stores").await?;
        Ok((refusal, values, updated))
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.conflict_target")]
fn a_partial_conflict_target_leaves_existing_rows_unchanged() {
    testo::action::execute::<State, ConflictTarget, ConflictTarget>(
        State::default(),
        &[ActionInstance::Sync(ConflictTarget)],
    );
}

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, read_rows, run_session, send_describe, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct MutationInputs;

impl Action for MutationInputs {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.mutation_inputs")]
fn refused_mutations_leave_the_target_unchanged() {
    testo::action::execute::<State, MutationInputs, MutationInputs>(
        State::default(),
        &[ActionInstance::Sync(MutationInputs)],
    );
}

impl Session for MutationInputs {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Items (n INTEGER)").await?;
        sql(&mut client, "CREATE TABLE Matches (k INTEGER)").await?;
        sql(&mut client, "INSERT INTO Items (n) VALUES (1)").await?;
        let read = "SELECT n FROM Items";
        let read_matches = "SELECT k FROM Matches";
        let message = "unsupported SQL: UPDATE and DELETE require a single table";
        for populated in [false, true] {
            if populated {
                sql(&mut client, "INSERT INTO Matches (k) VALUES (1)").await?;
            }
            for query in [
                "UPDATE Items SET n = 2 FROM Matches WHERE n = 1",
                "DELETE FROM Items USING Matches WHERE n = 1",
                "UPDATE Items SET n = 2 FROM Matches WHERE n = k RETURNING n",
                "DELETE FROM Items USING Matches WHERE n = k RETURNING n",
                "UPDATE Items JOIN Matches ON n = k SET n = 2",
                "DELETE FROM Items JOIN Matches ON n = k",
                "DELETE FROM Items, Matches",
                "DELETE Matches FROM Items",
            ] {
                assert_error(sql(&mut client, query).await, query, "42601", message);
                send_describe(&mut client, query).await?;
                assert_error(read_rows(&mut client).await, query, "42601", message);
                assert_eq!(sql(&mut client, read).await?.column(), ["1"], "{query}");
                let matches = sql(&mut client, read_matches).await?;
                if populated {
                    assert_eq!(matches.column(), ["1"], "{query}");
                } else {
                    assert!(matches.rows.is_empty(), "{query}");
                }
            }
        }
        sql(&mut client, "UPDATE Items SET n = 2 WHERE n = 1").await?;
        assert_eq!(sql(&mut client, read).await?.column(), ["2"]);
        sql(&mut client, "DELETE FROM Items WHERE n = 2").await?;
        assert!(sql(&mut client, read).await?.rows.is_empty());
        Ok(())
    }
}

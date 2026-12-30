use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct Checks;

impl Action for Checks {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.check_constraints")]
fn an_unsupported_check_cannot_publish_a_table_or_cascade() {
    testo::action::execute::<State, Checks, Checks>(
        State::default(),
        &[ActionInstance::Sync(Checks)],
    );
}

impl Session for Checks {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Parents (n INT)").await?;
        for statement in [
            "CREATE TABLE Items (n INT CONSTRAINT positive CHECK (n > 0))",
            "CREATE TABLE Items (n INT, CONSTRAINT positive CHECK (n > 0))",
            "CREATE TABLE Items (n INT REFERENCES Parents(n) ON DELETE CASCADE, CHECK (n > 0))",
        ] {
            refused(&mut client, statement).await;
        }
        // Reusing the name proves that no rejected CREATE installed a table.
        sql(&mut client, "CREATE TABLE Items (n INT)").await?;
        sql(&mut client, "INSERT INTO Items (n) VALUES (1)").await?;
        for statement in [
            "ALTER TABLE Items ADD CONSTRAINT positive CHECK (n > 0)",
            "ALTER TABLE Items ADD COLUMN quantity INT CHECK (quantity > 0)",
            "ALTER TABLE Items ADD FOREIGN KEY (n) REFERENCES Parents(n) ON DELETE CASCADE, ADD CHECK (n > 0)",
        ] {
            refused(&mut client, statement).await;
        }
        // A leaked foreign key from either statement would remove this row.
        sql(&mut client, "INSERT INTO Parents (n) VALUES (1)").await?;
        sql(&mut client, "DELETE FROM Parents WHERE n = 1").await?;
        assert_eq!(
            sql(&mut client, "SELECT n FROM Items").await?.column(),
            ["1"]
        );
        sql(&mut client, "UPDATE Items SET n = 0 WHERE n = 1").await?;
        assert_eq!(
            sql(&mut client, "SELECT n FROM Items").await?.column(),
            ["0"]
        );
        Ok(())
    }
}

async fn refused(client: &mut TcpStream, statement: &str) {
    assert_error(
        sql(client, statement).await,
        statement,
        "42601",
        "unsupported SQL: CHECK constraints are not supported",
    );
}

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct TableRoute;

impl Action for TableRoute {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_route")]
fn table_names_must_not_select_introspection() {
    testo::action::execute::<State, TableRoute, TableRoute>(
        State::default(),
        &[ActionInstance::Sync(TableRoute)],
    );
}

impl Session for TableRoute {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for name in ["__schema", "__type", "__typename"] {
            for identifier in [name.to_owned(), format!("\"{name}\"")] {
                let query = format!("CREATE TABLE {identifier} (k TEXT PRIMARY KEY)");
                assert_error(
                    sql(&mut client, &query).await,
                    &query,
                    "42601",
                    "unsupported SQL: table name is reserved for GraphQL introspection",
                );
            }
        }
        let tables = "SELECT table_name FROM information_schema.tables";
        assert!(sql(&mut client, tables).await?.rows.is_empty());
        sql(&mut client, "CREATE TABLE Items (k TEXT PRIMARY KEY)").await?;
        sql(&mut client, "INSERT INTO Items (k) VALUES ('value')").await?;
        assert_eq!(
            sql(&mut client, "SELECT k FROM Items").await?.column(),
            ["value"]
        );
        assert_eq!(sql(&mut client, tables).await?.column(), ["Items"]);
        Ok(())
    }
}

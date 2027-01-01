use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct MissingRelation;

impl Action for MissingRelation {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.missing_relation")]
fn absent_tables_fail_before_an_ordinary_request() {
    testo::action::execute::<State, MissingRelation, MissingRelation>(
        State::default(),
        &[ActionInstance::Sync(MissingRelation)],
    );
}

impl Session for MissingRelation {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Items (n INTEGER)").await?;
        let message = r#"relation "Missing" does not exist"#;
        for query in [
            "SELECT n FROM Missing",
            "SELECT DISTINCT n FROM Missing",
            "(SELECT n FROM Missing)",
            "SELECT n FROM Missing WHERE n = 3",
            "SELECT COUNT(*) FROM Missing",
            "INSERT INTO Missing (n) VALUES (3)",
            "UPDATE Missing SET n = 4 WHERE n = 3",
            "DELETE FROM Missing WHERE n = 3",
            "DELETE FROM Missing WHERE n = 3 RETURNING n",
        ] {
            assert_error(sql(&mut client, query).await, query, "42P01", message);
            super::send_parse(&mut client, query).await?;
            if query.contains("SELECT") || query.contains("RETURNING") {
                super::prepared::send_requests(&mut client, &[(b'D', b"S\0"), (b'S', &[])]).await?;
                assert_error(super::read_rows(&mut client).await, query, "42P01", message);
                super::prepared::send_requests(
                    &mut client,
                    &[(b'B', &[0; 8]), (b'D', b"P\0"), (b'S', &[])],
                )
                .await?;
                assert_error(super::read_rows(&mut client).await, query, "42P01", message);
            }
            super::prepared::send_requests(
                &mut client,
                &[(b'B', &[0; 8]), (b'E', &[0; 5]), (b'S', &[])],
            )
            .await?;
            assert_error(super::read_rows(&mut client).await, query, "42P01", message);
        }
        for query in ["SELECT n FROM Items", "SELECT DISTINCT n FROM Items"] {
            let output = sql(&mut client, query).await?;
            assert_eq!(output.fields, [("n".into(), 20)]);
            assert!(output.rows.is_empty());
        }
        assert_eq!(sql(&mut client, "SELECT 1").await?.column(), ["1"]);
        Ok(())
    }
}

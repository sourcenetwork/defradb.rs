use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct CharacterWidth;

impl Action for CharacterWidth {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.character_width")]
fn bounded_and_padded_text_cannot_become_unrestricted() {
    testo::action::execute::<State, CharacterWidth, CharacterWidth>(
        State::default(),
        &[ActionInstance::Sync(CharacterWidth)],
    );
}

impl Session for CharacterWidth {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for declaration in [
            "VARCHAR(2)",
            "VARCHAR(8)",
            "CHARACTER VARYING(2)",
            "CHAR VARYING(2)",
            "CHAR(2)",
            "CHARACTER(8)",
            "CHAR",
            "CHARACTER",
        ] {
            let query = format!("CREATE TABLE Codes (seq INT, code {declaration})");
            assert_error(
                sql(&mut client, &query).await,
                &query,
                "42601",
                "unsupported SQL: bounded or fixed-width character columns are not supported",
            );
        }
        sql(
            &mut client,
            "CREATE TABLE Codes (seq INT, a TEXT, b VARCHAR, c CHARACTER VARYING, d CHAR VARYING)",
        )
        .await?;
        for (query, expected) in [
            (
                "INSERT INTO Codes (seq, a, b, c, d) VALUES (1, 'éx', 'éx', 'éx', 'éx')",
                "éx",
            ),
            (
                "UPDATE Codes SET a = 'éxy', b = 'éxy', c = 'éxy', d = 'éxy' WHERE seq = 1",
                "éxy",
            ),
        ] {
            sql(&mut client, query).await?;
            let result = sql(&mut client, "SELECT a, b, c, d FROM Codes").await?;
            assert_eq!(result.rows, [vec![Some(expected.to_owned()); 4]], "{query}");
        }
        Ok(())
    }
}

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct FloatUnderflow;

impl Action for FloatUnderflow {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.float8_underflow")]
fn nonzero_double_precision_literals_cannot_vanish() {
    testo::action::execute::<State, FloatUnderflow, FloatUnderflow>(
        State::default(),
        &[ActionInstance::Sync(FloatUnderflow)],
    );
}

impl Session for FloatUnderflow {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Samples (seq INT, reading DOUBLE PRECISION, label TEXT)",
        )
        .await?;
        for query in [
            "INSERT INTO Samples (seq, reading) VALUES (1, 1.0e-400)",
            "INSERT INTO Samples (seq, reading) VALUES (2, -1.0e-400)",
            "INSERT INTO Samples (seq, reading) VALUES (3, '1E-400')",
            "INSERT INTO Samples (seq, reading) VALUES (4, 1.0), (5, '-2e-500')",
        ] {
            assert_error(
                sql(&mut client, query).await,
                query,
                "22003",
                "double precision out of range",
            );
        }
        assert!(sql(&mut client, "SELECT seq FROM Samples")
            .await?
            .rows
            .is_empty());
        sql(&mut client, "INSERT INTO Samples (seq, reading, label) VALUES (6, 0.0e-400, '1.0e-400'), (7, 5.0e-324, '-1.0e-400')").await?;
        for query in [
            "UPDATE Samples SET reading = -1.0E-400 WHERE seq = 7",
            "DELETE FROM Samples WHERE reading = '1.0e-400'",
        ] {
            assert_error(
                sql(&mut client, query).await,
                query,
                "22003",
                "double precision out of range",
            );
        }
        let result = sql(
            &mut client,
            "SELECT reading, label FROM Samples ORDER BY seq",
        )
        .await?;
        assert_eq!(result.rows.len(), 2);
        for (row, (bits, text)) in result.rows.iter().zip([(0, "1.0e-400"), (1, "-1.0e-400")]) {
            let reading = row[0].as_deref().unwrap().parse::<f64>().unwrap();
            assert_eq!(reading.to_bits(), bits);
            assert_eq!(row[1].as_deref(), Some(text));
        }
        Ok(())
    }
}

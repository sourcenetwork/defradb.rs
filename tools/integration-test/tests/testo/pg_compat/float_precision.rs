use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, read_rows, run_session, send_describe, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct FloatPrecision;

impl Action for FloatPrecision {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.float_precision")]
fn float_precision_selects_the_stored_and_described_type() {
    testo::action::execute::<State, FloatPrecision, FloatPrecision>(
        State::default(),
        &[ActionInstance::Sync(FloatPrecision)],
    );
}

impl Session for FloatPrecision {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for query in [
            "CREATE TABLE Samples (a TEXT, b FLOAT(0))",
            "CREATE TABLE Samples (a TEXT, b FLOAT(54))",
        ] {
            assert_error(
                sql(&mut client, query).await,
                query,
                "42601",
                "unsupported SQL: FLOAT precision must be between 1 and 53",
            );
        }
        sql(&mut client, "CREATE TABLE Samples (a REAL, b FLOAT(24), c DOUBLE PRECISION, d FLOAT4, e FLOAT(25), f FLOAT, g FLOAT(53), h FLOAT8, i FLOAT(1))").await?;
        let select = "SELECT a, b, c, d, e, f, g, h, i FROM Samples";
        send_describe(&mut client, select).await?;
        let description = read_rows(&mut client).await?;
        assert_eq!(
            description.fields,
            [
                ("a", 700),
                ("b", 700),
                ("c", 701),
                ("d", 700),
                ("e", 701),
                ("f", 701),
                ("g", 701),
                ("h", 701),
                ("i", 700)
            ]
            .map(|(name, oid)| (name.to_owned(), oid))
        );
        sql(&mut client, "INSERT INTO Samples (a, b, c, d, e, f, g, h, i) VALUES \
            (16777217, 16777217, 16777217, 16777217, 16777217, 16777217, 16777217, 16777217, 16777217)").await?;
        let output = sql(&mut client, select).await?;
        assert_eq!(output.fields, description.fields);
        assert_eq!(output.rows.len(), 1);
        for ((name, oid), cell) in output.fields.iter().zip(&output.rows[0]) {
            let expected = if *oid == 700 {
                16_777_216.0
            } else {
                16_777_217.0
            };
            assert_eq!(
                cell.as_deref().unwrap().parse::<f64>().unwrap(),
                expected,
                "{name}"
            );
        }
        Ok(())
    }
}

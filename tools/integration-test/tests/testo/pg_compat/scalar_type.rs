use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct ScalarType;

impl Action for ScalarType {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.scalar_type")]
fn float_aggregate_types_do_not_follow_the_rendered_value() {
    testo::action::execute::<State, ScalarType, ScalarType>(
        State::default(),
        &[ActionInstance::Sync(ScalarType)],
    );
}

impl Session for ScalarType {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Measures (amount DOUBLE PRECISION, n INTEGER)",
        )
        .await?;
        let totals = "SELECT SUM(amount) AS total, AVG(n) AS mean, MIN(amount) AS low, \
                      MAX(amount) AS high, COUNT(*) AS tally, SUM(n) AS whole FROM Measures";
        let fields = [
            ("total", 701),
            ("mean", 701),
            ("low", 701),
            ("high", 701),
            ("tally", 20),
            ("whole", 20),
        ]
        .map(|(name, oid)| (name.to_owned(), oid));
        let empty = sql(&mut client, totals).await?;
        assert_eq!(empty.fields, fields);
        assert_eq!(
            empty.rows,
            [[Some("0"), Some("0"), None, None, Some("0"), Some("0")]
                .map(|v| v.map(str::to_owned))]
        );
        sql(
            &mut client,
            "INSERT INTO Measures (amount, n) VALUES (1.25, 1), (0.75, 2)",
        )
        .await?;
        for (action, expected) in [
            (None, [2.0, 1.5, 0.75, 1.25, 2.0, 3.0]),
            (Some("BEGIN"), [2.0, 1.5, 0.75, 1.25, 2.0, 3.0]),
            (
                Some("UPDATE Measures SET amount = 1.0 WHERE n = 2"),
                [2.25, 1.5, 1.0, 1.25, 2.0, 3.0],
            ),
            (Some("ROLLBACK"), [2.0, 1.5, 0.75, 1.25, 2.0, 3.0]),
        ] {
            if let Some(query) = action {
                sql(&mut client, query).await?;
            }
            let response = sql(&mut client, totals).await?;
            assert_eq!(response.fields, fields);
            assert_eq!(response.rows.len(), 1);
            let actual: Vec<f64> = response.rows[0]
                .iter()
                .map(|v| v.as_deref().unwrap().parse().unwrap())
                .collect();
            assert_eq!(actual, expected, "{action:?}");
        }
        Ok(())
    }
}

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{query, rows, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct AverageBoundary;

impl Action for AverageBoundary {
    type TState = State;
    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(super::run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for AverageBoundary {
    type Output = ();
    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Bounds (id INTEGER, v BIGINT, f DOUBLE PRECISION)",
        )
        .await?;
        sql(&mut client, "INSERT INTO Bounds (id,v,f) VALUES (1,9223372036854775807,1e308),(2,9223372036854775807,1e308),(3,-9223372036854775808,-1e308),(4,-9223372036854775808,-1e308)").await?;
        for (filter, expected) in [
            (" WHERE v>0", "9.223372036854776e18"),
            (" WHERE v<0", "-9.223372036854776e18"),
            ("", "-0.5"),
        ] {
            let response = rows(
                &mut client,
                &format!("SELECT AVG(v) FROM Bounds{filter} HAVING COUNT(*)>0"),
                &[&[Some(expected)]],
            )
            .await?;
            assert_eq!(response.labels, ["avg"]);
            assert_eq!(response.types, [701]);
        }
        for (filter, expected) in [(" WHERE v>0", "1e308"), (" WHERE v<0", "-1e308"), ("", "0")] {
            rows(
                &mut client,
                &format!("SELECT AVG(f) FROM Bounds{filter} HAVING COUNT(*)>0"),
                &[&[Some(expected)]],
            )
            .await?;
        }
        rows(
            &mut client,
            "SELECT AVG(v) FROM Bounds GROUP BY v HAVING COUNT(*)>0 ORDER BY AVG(v)",
            &[
                &[Some("-9.223372036854776e18")],
                &[Some("9.223372036854776e18")],
            ],
        )
        .await?;
        let response = query(
            &mut client,
            "SELECT SUM(v) FROM Bounds WHERE v>0 HAVING COUNT(*)>0",
        )
        .await?;
        assert_eq!(response.kinds, b"EZ");
        assert_eq!(
            response.error,
            Some(("22003".into(), "integer out of range".into()))
        );
        // Only the final sum has to fit, not each running one.
        rows(
            &mut client,
            "SELECT SUM(v) FROM Bounds HAVING SUM(v) < 0",
            &[&[Some("-2")]],
        )
        .await?;
        sql(&mut client, "INSERT INTO Bounds (id, f) VALUES (5, 1e-16)").await?;
        rows(
            &mut client,
            "SELECT AVG(f) FROM Bounds HAVING AVG(f) > 0",
            &[&[Some(&format!("{:e}", 1e-16_f64 / 5.0))]],
        )
        .await?;
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.postgres.aggregate.having")]
fn average_keeps_representable_boundary_results() {
    testo::action::execute::<State, AverageBoundary, AverageBoundary>(
        State::default(),
        &[ActionInstance::Sync(AverageBoundary)],
    );
}

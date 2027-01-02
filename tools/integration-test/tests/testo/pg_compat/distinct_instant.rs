use chrono::DateTime;
use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct DistinctInstant;

impl Action for DistinctInstant {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.distinct_instant")]
fn distinct_uses_instants_only_for_timestamp_columns() {
    testo::action::execute::<State, DistinctInstant, DistinctInstant>(
        State::default(),
        &[ActionInstance::Sync(DistinctInstant)],
    );
}

impl Session for DistinctInstant {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Clocks (seq INT, stamp TIMESTAMPTZ, label TEXT)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Clocks (seq, stamp, label) VALUES \
            (1, '2025-01-01T12:00:00Z', '2025-01-01T12:00:00Z'), \
            (2, '2025-01-01T14:00:00+02:00', '2025-01-01T14:00:00+02:00'), \
            (3, '2025-01-01T12:00:00.001Z', '2025-01-01T12:00:00.001Z'), \
            (4, NULL, NULL), (5, NULL, NULL)",
        )
        .await?;
        let times = sql(&mut client, "SELECT DISTINCT stamp FROM Clocks").await?;
        assert_eq!(times.fields, [("stamp".to_owned(), 1184)]);
        let mut actual: Vec<_> = times
            .rows
            .iter()
            .map(|row| {
                row[0]
                    .as_deref()
                    .map(|s| DateTime::parse_from_rfc3339(s).unwrap())
            })
            .collect();
        actual.sort_unstable();
        assert_eq!(
            actual,
            [
                None,
                Some(DateTime::parse_from_rfc3339("2025-01-01T12:00:00Z").unwrap()),
                Some(DateTime::parse_from_rfc3339("2025-01-01T12:00:00.001Z").unwrap())
            ]
        );
        let mut text = sql(&mut client, "SELECT DISTINCT label FROM Clocks").await?;
        text.rows.sort_unstable();
        assert_eq!(
            text.rows,
            [
                None,
                Some("2025-01-01T12:00:00.001Z"),
                Some("2025-01-01T12:00:00Z"),
                Some("2025-01-01T14:00:00+02:00")
            ]
            .map(|s| vec![s.map(str::to_owned)])
        );
        let pairs = sql(&mut client, "SELECT DISTINCT stamp, label FROM Clocks").await?;
        let mut labels = Vec::new();
        for mut row in pairs.rows {
            let instant = |s: &str| DateTime::parse_from_rfc3339(s).unwrap();
            assert_eq!(
                row[0].as_deref().map(instant),
                row[1].as_deref().map(instant)
            );
            row.remove(0);
            labels.push(row);
        }
        labels.sort_unstable();
        assert_eq!(labels, text.rows);
        Ok(())
    }
}

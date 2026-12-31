use chrono::DateTime;
use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct TimestampPrecision;

impl Action for TimestampPrecision {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.timestamp_precision")]
fn explicit_timestamp_precision_cannot_be_discarded() {
    testo::action::execute::<State, TimestampPrecision, TimestampPrecision>(
        State::default(),
        &[ActionInstance::Sync(TimestampPrecision)],
    );
}

impl Session for TimestampPrecision {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for declaration in [
            "TIMESTAMP(0)",
            "TIMESTAMPTZ(0)",
            "TIMESTAMPTZ(3)",
            "TIMESTAMP(3) WITH TIME ZONE",
            "TIMESTAMP(6) WITHOUT TIME ZONE",
        ] {
            let query = format!("CREATE TABLE Events (seq INT, stamp {declaration})");
            assert_error(
                sql(&mut client, &query).await,
                &query,
                "42601",
                "unsupported SQL: explicit timestamp precision is not supported",
            );
        }
        sql(
            &mut client,
            "CREATE TABLE Events (seq INT, stamp TIMESTAMPTZ)",
        )
        .await?;
        for (query, expected) in [
            (
                "INSERT INTO Events (seq, stamp) VALUES (1, '2024-01-01T12:00:00.1234Z')",
                "2024-01-01T12:00:00.1234Z",
            ),
            (
                "UPDATE Events SET stamp = '2024-01-01T12:00:00.4567Z' WHERE seq = 1",
                "2024-01-01T12:00:00.4567Z",
            ),
        ] {
            sql(&mut client, query).await?;
            let result = sql(&mut client, "SELECT stamp FROM Events").await?;
            assert_eq!(result.fields, [("stamp".to_owned(), 1184)]);
            let values = result.column();
            assert_eq!(values.len(), 1);
            assert_eq!(
                DateTime::parse_from_rfc3339(&values[0]).unwrap(),
                DateTime::parse_from_rfc3339(expected).unwrap(),
                "{query}"
            );
        }
        Ok(())
    }
}

use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::run;

#[derive(Clone, Debug, Serialize)]
struct TypedEquality;

impl Action for TypedEquality {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let mut responses = run(state, &[
            "CREATE TABLE Clocks (id INTEGER, at TIMESTAMP WITH TIME ZONE, rate DOUBLE PRECISION, bucket INTEGER)",
            "INSERT INTO Clocks (id, at, rate, bucket) VALUES \
             (1, '2020-01-01T00:00:00Z', 0.0, 0), \
             (2, '2020-01-01T01:00:00+01:00', -0.0, 0), \
             (3, '2020-01-01T00:00:00.001Z', 2.5, 2)",
        ], [
            // Only one spelling of midnight reaches the joined fetch.
            "SELECT l.id AS lid, r.id AS rid FROM Clocks l JOIN Clocks r ON (l.at = r.at) WHERE l.id = 1",
            "SELECT l.id AS lid, COUNT(*) AS n FROM Clocks l JOIN Clocks r ON r.at = l.at GROUP BY l.id",
            "SELECT l.id AS lid, COUNT(*) AS n FROM Clocks l JOIN Clocks r ON l.rate = r.rate GROUP BY l.id",
            "SELECT l.id AS lid, COUNT(r.id) AS n FROM Clocks l LEFT JOIN Clocks r ON r.bucket = l.rate GROUP BY l.id",
        ], ["SELECT l.id AS lid, r.id AS rid FROM Clocks l JOIN Clocks r ON (l.at = r.at) WHERE l.id = $1"]);
        let mut check = |expected: &[[&str; 2]]| {
            let mut rows = responses.next().unwrap().unwrap().rows;
            rows.sort_unstable();
            assert_eq!(
                rows,
                expected
                    .iter()
                    .map(|row| row.map(|v| Some(v.to_owned())))
                    .collect::<Vec<_>>()
            );
        };
        check(&[["1", "1"], ["1", "2"]]);
        check(&[["1", "2"], ["2", "2"], ["3", "1"]]);
        check(&[["1", "2"], ["2", "2"], ["3", "1"]]);
        check(&[["1", "2"], ["2", "2"], ["3", "0"]]);
        assert_eq!(
            responses.next().unwrap().unwrap().fields,
            [("lid".to_owned(), 20), ("rid".to_owned(), 20)]
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn joins_compare_typed_on_keys() {
    testo::action::execute::<State, TypedEquality, TypedEquality>(
        State::default(),
        &[ActionInstance::Sync(TypedEquality)],
    );
}

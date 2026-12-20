use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::run;

#[derive(Clone, Debug, Serialize)]
struct NullPredicates;

macro_rules! query {
    ($predicate:literal) => {
        concat!(
            "SELECT l.id FROM Samples l JOIN Samples r ON l.id = r.id WHERE ",
            $predicate,
            " GROUP BY l.id"
        )
    };
}

const CASES: &[(&str, &[&str])] = &[
    (query!("r.n IS NULL"), &["1"]),
    (query!("r.n <> 5"), &["2", "4"]),
    (query!("NOT (r.n = 5)"), &["2", "4"]),
    (query!("NOT (r.n <> 5)"), &["3"]),
    (query!("r.n = NULL"), &[]),
    (query!("NOT (r.n = NULL)"), &[]),
    (query!("r.n NOT IN (5, NULL)"), &[]),
    (query!("NOT (r.n NOT IN (5, NULL))"), &["3"]),
    (query!("r.n NOT IN (5)"), &["2", "4"]),
    (query!("NOT (r.n > 5)"), &["2", "3"]),
    (query!("NOT (r.n <= 5)"), &["4"]),
    (query!("NOT (r.n BETWEEN NULL AND 5)"), &["4"]),
    (query!("NOT (r.label ILIKE 'f%')"), &["2", "4"]),
    (query!("NOT (r.n IS NOT NULL)"), &["1"]),
    // FALSE AND UNKNOWN is FALSE, but FALSE OR UNKNOWN is still UNKNOWN.
    (query!("NOT (r.n > 5 AND r.n = NULL)"), &["2", "3"]),
    (query!("NOT (r.n > 5 OR r.n = NULL)"), &[]),
];

impl Action for NullPredicates {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let mut responses = run(
            state,
            &[
                "CREATE TABLE Samples (id INTEGER, n INTEGER, label TEXT)",
                "INSERT INTO Samples (id, n, label) VALUES \
                 (1, NULL, NULL), (2, 3, 'three'), (3, 5, 'Five'), (4, 7, 'seven')",
            ],
            CASES.iter().map(|&(sql, _)| sql),
            [],
        );
        for &(sql, expected) in CASES {
            let mut rows = responses.next().unwrap().unwrap().rows;
            rows.sort_unstable();
            assert_eq!(rows.len(), expected.len(), "{sql}: {rows:?}");
            for (row, &id) in rows.iter().zip(expected) {
                assert_eq!(row[0].as_deref(), Some(id), "{sql}");
            }
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn join_where_preserves_unknown_under_not() {
    testo::action::execute::<State, NullPredicates, NullPredicates>(
        State::default(),
        &[ActionInstance::Sync(NullPredicates)],
    );
}

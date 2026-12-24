use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct NullPredicates;

const CASES: &[(&str, &[&str])] = &[
    ("n IS NULL AND label IS NULL", &["missing"]),
    ("n IN (1, NULL)", &["one"]),
    ("n IN (NULL)", &[]),
    ("n NOT IN (1, NULL)", &[]),
    ("NOT (n IN (1, NULL))", &[]),
    ("NOT (n NOT IN (1, NULL))", &["one"]),
    ("n NOT IN (1)", &["two", "zero"]),
    ("label NOT LIKE 'x%'", &["two", "zero"]),
    ("NOT (label LIKE 'x%')", &["two", "zero"]),
    ("label NOT ILIKE 'x%'", &["zero"]),
    ("NOT (label ILIKE 'x%')", &["zero"]),
    ("label LIKE NULL", &[]),
    ("label NOT ILIKE NULL", &[]),
    ("n BETWEEN NULL AND 5", &[]),
    ("n NOT BETWEEN NULL AND 1", &["two"]),
    ("NOT (n BETWEEN 1 AND NULL)", &["zero"]),
    // For zero the final two terms are both false, despite the unknown IN.
    (
        "NOT (n IN (1, NULL) AND (label ILIKE 'x%' OR n BETWEEN 1 AND NULL))",
        &["zero"],
    ),
];

impl Action for NullPredicates {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let (results, mut remaining) = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        for ((predicate, expected), mut rows) in CASES.iter().zip(results) {
            rows.sort_unstable();
            assert_eq!(rows.as_slice(), *expected, "{predicate}");
        }
        remaining.sort_unstable();
        assert_eq!(remaining, ["changed", "missing", "two"]);
    }
}

impl Session for NullPredicates {
    type Output = (Vec<Vec<String>>, Vec<String>);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        for query in [
            "CREATE TABLE Samples (marker TEXT, n INTEGER, label TEXT)",
            "INSERT INTO Samples (marker, n, label) VALUES \
             ('missing', NULL, NULL), ('zero', 0, 'abc'), ('one', 1, 'xray'), ('two', 2, 'Xray')",
        ] {
            sql(&mut client, query).await?;
        }
        let mut results = Vec::with_capacity(CASES.len());
        for (predicate, _) in CASES {
            let query = format!("SELECT marker FROM Samples WHERE {predicate}");
            results.push(sql(&mut client, &query).await?.column());
        }
        // Neither mutation should touch the null row.
        for query in [
            "UPDATE Samples SET marker = 'changed' WHERE n IN (1, NULL)",
            "DELETE FROM Samples WHERE n NOT IN (1, 2)",
        ] {
            sql(&mut client, query).await?;
        }
        let remaining = sql(&mut client, "SELECT marker FROM Samples").await?;
        Ok((results, remaining.column()))
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.where.nulls")]
fn where_preserves_unknown_under_not() {
    testo::action::execute::<State, NullPredicates, NullPredicates>(
        State::default(),
        &[ActionInstance::Sync(NullPredicates)],
    );
}

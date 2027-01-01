use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, Response};

#[derive(Clone, Debug, Serialize)]
enum Bytea {
    ReadsAndFilters,
}

impl Action for Bytea {
    type TState = State;

    fn execute(&self, state: &mut State) {
        match self {
            Self::ReadsAndFilters => reads_and_filters(state),
        }
    }
}

fn run<Q, const N: usize>(
    state: &mut State,
    setup: &[&'static str],
    queries: Q,
    descriptions: [&'static str; N],
) -> std::vec::IntoIter<Response>
where
    Q: IntoIterator<Item = &'static str>,
{
    let queries: Vec<_> = setup.iter().copied().chain(queries).collect();
    let edge = edge::testing::edge();
    let runner = edge.clone();
    let responses = state
        .block_on(edge.spawn(async move {
            super::run_session(runner, (queries.as_slice(), descriptions.as_slice())).await
        }))
        .unwrap();
    let mut responses = responses.into_iter();
    for statement in setup {
        responses
            .next()
            .unwrap()
            .unwrap_or_else(|err| panic!("{statement}: {err}"));
    }
    responses
}

const SCHEMA: [&str; 2] = [
    "CREATE TABLE Files (name TEXT, payload BYTEA)",
    "INSERT INTO Files (name, payload) VALUES ('dead', '\\xdeadbeef'), ('escaped', 'abc'), ('empty', NULL)",
];

fn rows(output: super::QueryOutput) -> Vec<(Option<String>, Option<String>)> {
    output
        .rows
        .into_iter()
        .map(|mut row| {
            assert_eq!(row.len(), 2, "expected two columns");
            let second = row.pop().unwrap();
            let first = row.pop().unwrap();
            (first, second)
        })
        .collect()
}

fn column(output: super::QueryOutput) -> Vec<String> {
    output.column()
}

fn reads_and_filters(state: &mut State) {
    let queries = [
        "SELECT name, payload FROM Files ORDER BY name",
        "SELECT name FROM Files WHERE payload = '\\xdeadbeef'",
        "SELECT name FROM Files WHERE payload = 'abc'",
        "SELECT name FROM Files WHERE payload IN ('\\xdeadbeef', 'abc') ORDER BY name",
        "INSERT INTO Files (name, payload) VALUES ('returned', '\\x01ff') RETURNING name, payload",
        "UPDATE Files SET payload = '\\x00' WHERE name = 'dead' RETURNING payload",
        "SELECT f.name, g.payload FROM Files f JOIN Files g ON f.name = g.name WHERE g.name = 'escaped'",
        "SELECT DISTINCT payload FROM Files WHERE name = 'escaped'",
        "SELECT name FROM Files WHERE payload LIKE '\\x%'",
    ];
    let mut results = run(state, &SCHEMA, queries, []);
    assert_eq!(
        rows(results.next().unwrap().unwrap()),
        [
            (Some("dead".into()), Some("\\xdeadbeef".into())),
            (Some("empty".into()), None),
            (Some("escaped".into()), Some("\\x616263".into())),
        ]
    );
    assert_eq!(column(results.next().unwrap().unwrap()), ["dead"]);
    assert_eq!(column(results.next().unwrap().unwrap()), ["escaped"]);
    assert_eq!(
        column(results.next().unwrap().unwrap()),
        ["dead", "escaped"]
    );
    assert_eq!(
        rows(results.next().unwrap().unwrap()),
        [(Some("returned".into()), Some("\\x01ff".into()))]
    );
    let updated = results.next().unwrap().unwrap();
    assert_eq!(column(updated), ["\\x00"]);
    let joined = results.next().unwrap().unwrap();
    assert_eq!(
        rows(joined),
        [(Some("escaped".into()), Some("\\x616263".into()))]
    );
    assert_eq!(column(results.next().unwrap().unwrap()), ["\\x616263"]);
    assert_error(
        results.next().unwrap(),
        "SELECT name FROM Files WHERE payload LIKE '\\x%'",
        "42883",
        "operator does not exist: bytea LIKE text",
    );
}

fn scenario(action: Bytea) {
    testo::action::execute::<State, Bytea, Bytea>(
        State::default(),
        &[ActionInstance::Sync(action)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.bytea")]
fn bytea_columns_hold_and_show_bytes() {
    scenario(Bytea::ReadsAndFilters);
}

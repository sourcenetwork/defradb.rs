use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session};

#[derive(Clone, Copy, Debug, Serialize)]
struct CreateTable;

impl Action for CreateTable {
    type TState = State;

    fn execute(&self, state: &mut State) {
        const SQL: &[&str] = &[
            "CREATE TABLE Snapshot AS SELECT 1 AS v",
            "CREATE TABLE Snapshot (v INT) AS SELECT 1",
            "CREATE TABLE Snapshot (v INT)",
            "SELECT v FROM Snapshot",
        ];
        let edge = edge::testing::edge();
        let mut replies = state
            .block_on(edge.spawn(run_session(edge.clone(), (SQL, &[] as &[&str]))))
            .unwrap()
            .into_iter();
        for statement in &SQL[..2] {
            assert_error(
                replies.next().unwrap(),
                statement,
                "42601",
                "unsupported SQL: CREATE TABLE AS is not supported",
            );
        }
        // Neither rejection may have claimed the name. Plain CREATE refuses duplicates.
        replies.next().unwrap().unwrap();
        let selected = replies.next().unwrap().unwrap();
        assert_eq!(selected.fields.len(), 1);
        assert_eq!(selected.fields[0].0, "v");
        assert!(selected.rows.is_empty());
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.create_table_source")]
fn create_table_as_never_creates_an_empty_substitute() {
    testo::action::execute::<State, CreateTable, CreateTable>(
        State::default(),
        &[ActionInstance::Sync(CreateTable)],
    );
}

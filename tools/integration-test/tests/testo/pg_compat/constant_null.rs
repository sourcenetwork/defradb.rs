use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::run_session;

#[derive(Clone, Copy, Debug, Serialize)]
struct ConstantNull;

impl Action for ConstantNull {
    type TState = State;

    fn execute(&self, state: &mut State) {
        const QUERIES: &[&str] = &[
            "SELECT NULL AS missing, '' AS blank",
            "SELECT 'present' AS label, CAST(NULL AS TEXT) AS absent",
        ];
        let edge = edge::testing::edge();
        let replies = state
            .block_on(edge.spawn(run_session(edge.clone(), (QUERIES, &[] as &[&str]))))
            .unwrap();
        let mut replies = replies.into_iter().map(Result::unwrap);
        let first = replies.next().unwrap();
        assert_eq!(first.fields, [("missing".into(), 25), ("blank".into(), 25)]);
        assert_eq!(first.rows, [[None, Some(String::new())]]);
        let second = replies.next().unwrap();
        assert_eq!(second.fields, [("label".into(), 25), ("absent".into(), 25)]);
        assert_eq!(second.rows, [[Some("present".to_owned()), None]]);
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.constant_null")]
fn null_and_empty_text_are_distinct_cells() {
    testo::action::execute::<State, ConstantNull, ConstantNull>(
        State::default(),
        &[ActionInstance::Sync(ConstantNull)],
    );
}

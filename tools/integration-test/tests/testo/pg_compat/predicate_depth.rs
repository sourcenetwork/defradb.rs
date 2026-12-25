use integration_test::test_case::State;
use query::DEFAULT_MAX_FILTER_DEPTH;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session};

#[derive(Clone, Copy, Debug, Serialize)]
struct PredicateDepth;

impl Action for PredicateDepth {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(check_depth(edge.clone())))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.predicate_depth")]
fn where_and_having_bound_boolean_depth() {
    testo::action::execute::<State, PredicateDepth, PredicateDepth>(
        State::default(),
        &[ActionInstance::Sync(PredicateDepth)],
    );
}

async fn check_depth(edge: edge::Edge) {
    let row = "n = 1 AND ".repeat(DEFAULT_MAX_FILTER_DEPTH);
    let group = "COUNT(*) = 2 OR ".repeat(DEFAULT_MAX_FILTER_DEPTH);
    let too_many_rows = format!("SELECT n FROM Items WHERE {row}n = 1 AND n = 1");
    let oid = "oid = 23 AND ".repeat(DEFAULT_MAX_FILTER_DEPTH);
    let catalog = format!("SELECT oid FROM pg_catalog.pg_type WHERE {oid}oid = 23 AND oid = 23");
    let grouped = "SELECT n, COUNT(*) FROM Items WHERE n > 0 AND n < 2 GROUP BY n HAVING";
    let at_limit = format!("{grouped} {group}COUNT(*) = 1");
    let too_many_groups = format!("{at_limit} OR COUNT(*) = 3");
    let queries = [
        "CREATE TABLE Items (n INTEGER)",
        "INSERT INTO Items (n) VALUES (1), (2)",
        &at_limit,
        &too_many_rows,
        &too_many_groups,
        &catalog,
    ];
    let rejected = &queries[3..];
    let mut replies = run_session(edge, (&queries[..], rejected))
        .await
        .into_iter();
    replies.next().unwrap().unwrap();
    replies.next().unwrap().unwrap();
    assert_eq!(
        replies.next().unwrap().unwrap().rows,
        [[Some("1".to_owned()), Some("1".to_owned())]]
    );
    let message = format!(
        "SQL parse error: expression exceeds maximum nesting depth of {DEFAULT_MAX_FILTER_DEPTH}"
    );
    for sql in rejected.iter().chain(rejected) {
        assert_error(replies.next().unwrap(), sql, "42601", &message);
    }
}

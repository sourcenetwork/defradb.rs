use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session};

#[derive(Clone, Copy, Debug, Serialize)]
struct ZeroLimit;

impl Action for ZeroLimit {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(check_pages(edge.clone())))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.select_limit_zero")]
fn zero_limit_preserves_the_projection() {
    testo::action::execute::<State, ZeroLimit, ZeroLimit>(
        State::default(),
        &[ActionInstance::Sync(ZeroLimit)],
    );
}

async fn check_pages(edge: edge::Edge) {
    const ZERO: &str = "SELECT name FROM People LIMIT 0";
    const QUERIES: &[&str] = &[
        "CREATE TABLE People (name TEXT)",
        "INSERT INTO People (name) VALUES ('Ada'), ('Bea')",
        "SELECT name FROM People ORDER BY name",
        "SELECT name FROM People ORDER BY name LIMIT 1",
        ZERO,
        "SELECT name FROM People LIMIT 0 OFFSET 1",
        "SELECT DISTINCT name FROM People WHERE name = 'Ada' LIMIT +0",
        "(SELECT name FROM People) LIMIT 0",
        "((SELECT name FROM People LIMIT 1) LIMIT 0) LIMIT 2",
        "BEGIN",
        ZERO,
        "ROLLBACK",
        "SELECT missing FROM People LIMIT 0",
        "(SELECT missing FROM People) LIMIT 0",
    ];
    let mut replies = run_session(edge, (QUERIES, &[ZERO][..])).await.into_iter();
    let mut next = || replies.next().unwrap().unwrap();
    next();
    next();
    let all = next();
    let fields = all.fields.clone();
    assert_eq!(fields, [("name".to_owned(), 25)]);
    assert_eq!(all.column(), ["Ada", "Bea"]);
    let first = next();
    assert_eq!(first.fields, fields);
    assert_eq!(first.column(), ["Ada"]);
    for query in &QUERIES[4..9] {
        let empty = next();
        assert_eq!(empty.fields, fields, "{query}");
        assert!(empty.rows.is_empty(), "{query}: {:?}", empty.rows);
    }
    next();
    let in_tx = next();
    assert_eq!(in_tx.fields, fields);
    assert!(in_tx.rows.is_empty());
    next();
    for query in &QUERIES[12..] {
        assert_error(
            replies.next().unwrap(),
            query,
            "XX000",
            r#"Cannot query field "missing" on type "People"."#,
        );
    }
    assert_eq!(replies.next().unwrap().unwrap().fields, fields);
}

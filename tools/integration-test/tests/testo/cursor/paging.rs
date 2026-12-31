use super::{around, capture_end, collection, doc, names, only, query, same, unordered, USERS};
use integration_test::actions::Actions;
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

const UNINDEXED: &str = "type User { name: String age: Int }";

fn users(sdl: &str, users: &[(&str, i64)]) -> Vec<Actions> {
    let mut actions = vec![collection(sdl)];
    actions.extend(
        users
            .iter()
            .map(|(name, age)| doc(json!({ "name": name, "age": age }))),
    );
    actions
}

/// Five `User`s with only a name, so `_docID` alone orders them.
fn named_only() -> Vec<Actions> {
    let mut actions = vec![collection(UNINDEXED)];
    actions.extend(["a", "b", "c", "d", "e"].map(|name| doc(json!({ "name": name }))));
    actions
}

fn end_cursor(has_next: Option<bool>) -> Value {
    let mut info = json!({ "endCursor": { "$match": "nonemptyString" } });
    if let Some(has_next) = has_next {
        info["hasNext"] = json!(has_next);
    }
    info
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn last_returns_the_final_rows() {
    let mut actions = users(
        USERS,
        &[("alice", 20), ("bob", 30), ("carol", 40), ("dave", 50)],
    );
    actions.push(
        query(
            "query { _cursor { User(last: 2, order: [{age: ASC}]) { name } } }",
            only("User", unordered(names(&["carol", "dave"]))),
        )
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn no_order_pages_by_doc_id_without_an_index() {
    let mut actions = users(UNINDEXED, &[("alpha", 1), ("beta", 2)]);
    actions.push(
        query(
            "query { _cursor { User(first: 2) { name } } }",
            only("User", unordered(names(&["alpha", "beta"]))),
        )
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn before_excludes_its_boundary() {
    let mut actions = users(USERS, &[("a", 20), ("b", 30), ("c", 40), ("d", 50)]);
    actions.extend([
        capture_end(
            query(
                "query { _cursor { User(first: 3, order: [{age: ASC}]) { name age } _pageInfo { endCursor } } }",
                json!({ "_cursor": {
                    "User": [{ "name": "a", "age": 20 }, { "name": "b", "age": 30 }, { "name": "c", "age": 40 }],
                    "_pageInfo": end_cursor(None),
                } }),
            ),
            "c",
        ),
        query(
            around(
                "query { _cursor { User(last: 2, before: \"",
                "c",
                "\", order: [{age: ASC}]) { name age } } }",
            ),
            only("User", json!([{ "name": "a", "age": 20 }, { "name": "b", "age": 30 }])),
        )
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn before_keeps_earlier_rows_with_the_same_age() {
    let mut actions = users(USERS, &[("A", 30), ("B", 30), ("C", 30), ("D", 30)]);
    actions.extend([
        query(
            "query { _cursor { User(first: 4, order: [{age: ASC}]) { name } } }",
            only("User", names(&["A", "B", "C", "D"])),
        )
        .into(),
        capture_end(
            query(
                "query { _cursor { User(first: 3, order: [{age: ASC}]) { name } _pageInfo { endCursor } } }",
                json!({ "_cursor": {
                    "User": names(&["A", "B", "C"]),
                    "_pageInfo": end_cursor(None),
                } }),
            ),
            "c",
        ),
        capture_end(
            query(
                around(
                    "query { _cursor { User(last: 2, before: \"",
                    "c",
                    "\", order: [{age: ASC}]) { name } _pageInfo { endCursor } } }",
                ),
                json!({ "_cursor": {
                    "User": names(&["A", "B"]),
                    "_pageInfo": end_cursor(None),
                } }),
            ),
            "b",
        ),
        query(
            around(
                "query { _cursor { User(last: 2, before: \"",
                "b",
                "\", order: [{age: ASC}]) { name } } }",
            ),
            only("User", names(&["A"])),
        )
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn pages_through_duplicate_index_keys() {
    let names = ["alice", "bob", "carol", "dave"];
    let mut actions = users(
        "type User { name: String age: Int @index score: Int }",
        &names.map(|name| (name, 30)),
    );
    let one_of_them = json!({ "name": { "$match": "all", "of": [
        { "$match": "unique", "name": "seen" },
        { "$match": "anyOf", "of": names },
    ] } });
    let pair = json!([one_of_them, one_of_them]);
    actions.extend([
        capture_end(
            query(
                "query { _cursor { User(first: 2, order: [{age: ASC}]) { name } _pageInfo { endCursor hasNext } } }",
                json!({ "_cursor": { "User": pair, "_pageInfo": end_cursor(Some(true)) } }),
            ),
            "second",
        ),
        query(
            around(
                "query { _cursor { User(first: 2, after: \"",
                "second",
                "\", order: [{age: ASC}]) { name } } }",
            ),
            only("User", pair),
        )
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn a_saved_cursor_resumes_tied_rows_after_restart() {
    use integration_test::actions::{NewNode, Request, Restart};
    use integration_test::m;
    use integration_test::scenario::{captures, Common, Text};

    // Restart leaves an in-memory node alone. Give this node its own store.
    let mut actions = vec![NewNode {
        database_dir: Some(String::new()),
        ..Default::default()
    }
    .into()];
    let names = ["alice", "bob", "carol", "dave"];
    actions.extend(users(USERS, &names.map(|name| (name, 30))));
    let row = json!({
        "_docID": m::all(json!([m::doc_id(), m::unique("ids")])),
        "name": m::all(json!([m::any_of(json!(names)), m::unique("names")])),
    });
    // Record the actual tie order, not an assumption about insertion order.
    actions.push(
        Request {
            common: Common {
                capture: captures([
                    ("one", "/data/_cursor/User/0"),
                    ("two", "/data/_cursor/User/1"),
                    ("three", "/data/_cursor/User/2"),
                    ("four", "/data/_cursor/User/3"),
                ]),
                ..Default::default()
            },
            ..super::page(
                "first: 4, order: {age: ASC}",
                None,
                "_docID name",
                super::rows(json!([row, row, row, row]), false, false),
            )
        }
        .into(),
    );
    let args = "first: 2, order: {age: ASC}";
    actions.push(capture_end(
        super::page(
            args,
            None,
            "_docID name",
            super::rows(json!([m::r("one"), m::r("two")]), true, false),
        ),
        "saved",
    ));
    actions.push(Restart::default().into());
    actions.push(
        super::page(
            args,
            Some(Text::reference("saved")),
            "_docID name",
            super::rows(json!([m::r("three"), m::r("four")]), false, true),
        )
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn first_after_follows_doc_id_desc() {
    let mut actions = named_only();
    actions.extend([
        query(
            "query { User(order: {_docID: DESC}) { name } }",
            json!({ "User": same("name", &["d0", "d1", "d2", "d3", "d4"]) }),
        )
        .into(),
        capture_end(
            query(
                "query { _cursor { User(first: 2, order: [{_docID: DESC}]) { name } _pageInfo { endCursor hasNext } } }",
                json!({ "_cursor": {
                    "User": same("name", &["d0", "d1"]),
                    "_pageInfo": end_cursor(Some(true)),
                } }),
            ),
            "d1",
        ),
        query(
            around(
                "query { _cursor { User(first: 2, after: \"",
                "d1",
                "\", order: [{_docID: DESC}]) { name } } }",
            ),
            only("User", same("name", &["d2", "d3"])),
        )
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.paging")]
fn last_before_follows_doc_id_desc() {
    let mut actions = named_only();
    actions.extend([
        query(
            "query { User(order: {_docID: DESC}) { name } }",
            json!({ "User": same("name", &["d0", "d1", "d2", "d3", "d4"]) }),
        )
        .into(),
        capture_end(
            query(
                "query { _cursor { User(first: 3, order: [{_docID: DESC}]) { name } _pageInfo { endCursor } } }",
                json!({ "_cursor": {
                    "User": same("name", &["d0", "d1", "d2"]),
                    "_pageInfo": end_cursor(None),
                } }),
            ),
            "d2",
        ),
        query(
            around(
                "query { _cursor { User(last: 2, before: \"",
                "d2",
                "\", order: [{_docID: DESC}]) { name } } }",
            ),
            only("User", unordered(same("name", &["d0", "d1"]))),
        )
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

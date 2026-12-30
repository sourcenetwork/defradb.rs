use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn add(collection: &str, key: &str, doc: Value) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        common: Common {
            capture: captures([(key, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn posts(titles: [&str; 2]) -> Vec<Actions> {
    let mut actions = vec![
        AddCollection {
            sdl: "type users { name: String posts: [posts] } type posts { title: String author: users }"
                .into(),
            ..Default::default()
        }
        .into(),
        add("users", "A", json!({"name": "A"})),
        add("users", "B", json!({"name": "B"})),
    ];
    for title in titles {
        actions.push(add(
            "posts",
            title,
            json!({"title": title, "_authorID": m::r("A")}),
        ));
    }
    actions.push(add(
        "posts",
        "z",
        json!({"title": "z", "_authorID": m::r("B")}),
    ));
    actions
}

fn logical_projections(id: &'static str, filter: &str, owner: &str, titles: &[&str]) {
    // A nonmatching sibling comes first. Matching a parent must not
    // filter that sibling out of its displayed posts.
    let mut actions = posts(["y", "x"]);
    for selection in [
        "",
        "posts { _docID }",
        "posts { _docID title }",
        "posts { title: _docID }",
    ] {
        let mut user = json!({"_docID": m::r(owner)});
        if !selection.is_empty() {
            let children: Vec<_> = titles
                .iter()
                .map(|&title| {
                    if selection == "posts { title: _docID }" {
                        json!({"title": m::r(title)})
                    } else if selection == "posts { _docID title }" {
                        json!({"_docID": m::r(title), "title": title})
                    } else {
                        json!({"_docID": m::r(title)})
                    }
                })
                .collect();
            user["posts"] = m::unordered(json!(children));
        }
        actions.push(
            Request {
                request: format!("{{ users(filter: {filter}) {{ _docID {selection} }} }}").into(),
                expected_data: json!({"users": [user]}),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.logical-projection")]
fn negation_tests_all_posts_before_projection() {
    logical_projections(
        integration_test::scenario_id!(),
        r#"{_not: {posts: {title: {_eq: "x"}}}}"#,
        "B",
        &["z"],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.logical-projection")]
fn conjunction_keeps_unselected_titles_for_matching() {
    logical_projections(
        integration_test::scenario_id!(),
        r#"{_and: [{posts: {title: {_eq: "x"}}}]}"#,
        "A",
        &["x", "y"],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.logical-projection")]
fn disjunction_keeps_unselected_titles_for_matching() {
    logical_projections(
        integration_test::scenario_id!(),
        r#"{_or: [{posts: {title: {_eq: "x"}}}]}"#,
        "A",
        &["x", "y"],
    );
}

fn select_posts(selection: &str, children: Option<Value>) -> Actions {
    let rows = ["x", "y"].map(|title| match &children {
        Some(list) => json!({"title": title, "author": {"posts": list}}),
        None => json!({"title": title}),
    });
    Request {
        request: r#"{ posts(filter: {author: {posts: {title: {_eq: "x"}}}}) { title INNER } }"#
            .replace("INNER", selection)
            .into(),
        expected_data: json!({"posts": m::unordered(json!(rows))}),
        ..Default::default()
    }
    .into()
}

fn compare_projections(titles: [&str; 2]) {
    let mut actions = posts(titles);
    actions.push(select_posts("", None));
    actions.push(select_posts(
        "author { posts { title } }",
        Some(m::unordered(json!([{"title": "x"}, {"title": "y"}]))),
    ));
    actions.push(select_posts(
        "author { posts { _docID } }",
        Some(m::unordered(json!([
            {"_docID": m::r("x")}, {"_docID": m::r("y")}
        ]))),
    ));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.root-projection")]
fn matching_post_first() {
    compare_projections(["x", "y"]);
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.root-projection")]
fn matching_post_last() {
    compare_projections(["y", "x"]);
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.root-projection")]
fn aliased_title() {
    let mut actions = posts(["x", "y"]);
    actions.push(select_posts(
        "author { posts { headline: title } }",
        Some(m::unordered(json!([{"headline": "x"}, {"headline": "y"}]))),
    ));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.root-projection")]
fn an_id_named_title_does_not_replace_the_filter_input() {
    let mut actions = posts(["y", "x"]);
    actions.push(select_posts(
        "author { posts { title: _docID } }",
        Some(m::unordered(json!([
            {"title": m::r("x")}, {"title": m::r("y")}
        ]))),
    ));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.root-projection")]
fn a_count_keeps_the_requested_id_named_title() {
    let mut actions = posts(["y", "x"]);
    actions.push(
        Request {
            request: r#"{ users(filter: {posts: {title: {_eq: "x"}, author: {name: {_eq: "A"}}}}) {
                name total: COUNT(posts: {}) posts { title: _docID author { name } }
            } }"#
                .into(),
            expected_data: json!({"users": [{"name":"A", "total":2, "posts":m::unordered(json!([
                {"title":m::r("x"), "author":{"name":"A"}},
                {"title":m::r("y"), "author":{"name":"A"}}
            ]))}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.root-projection")]
fn similarity_named_title_does_not_overwrite_the_predicate() {
    let mut actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type users { name: String posts: [posts] } type posts { title: String points: [Int!] author: users }"
                .into(),
            ..Default::default()
        }
        .into(),
        add("users", "A", json!({"name":"A"})),
    ];
    for (title, points) in [("x", [1, 0]), ("y", [0, 1])] {
        actions.push(add(
            "posts",
            title,
            json!({"title":title, "points":points, "_authorID":m::r("A")}),
        ));
    }
    actions.push(select_posts(
        "author { posts { title: SIMILARITY(points: {vector: [1, 0]}) } }",
        Some(m::unordered(json!([{"title":1.0}, {"title":0.0}]))),
    ));
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.filter.root-projection")]
fn nested_author_name() {
    let mut actions = posts(["x", "y"]);
    actions.push(
        Request {
            request: r#"{ users(filter: {posts: {author: {name: {_eq: "A"}}}}) {
                name posts { title author { _docID } }
            } }"#
                .into(),
            expected_data: json!({"users": [{"name": "A", "posts": m::unordered(json!([
                {"title": "x", "author": {"_docID": m::r("A")}},
                {"title": "y", "author": {"_docID": m::r("A")}}
            ]))}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

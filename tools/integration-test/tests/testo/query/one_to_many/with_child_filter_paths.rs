use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn add(collection: &str, key: &str, fields: Value) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(fields),
        common: Common {
            capture: captures([(key, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn library() -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![
        AddCollection {
            sdl: r#"
                type users { name: String posts: [posts] }
                type posts { title: String author: users metadata: JSON publisher: Publisher }
                type Publisher { name: String country: Country }
                type Country { code: String }
            "#
            .into(),
            ..Default::default()
        }
        .into(),
        add("users", "A", json!({"name": "A"})),
        add("users", "B", json!({"name": "B"})),
        add("Country", "uk", json!({"code": "GB"})),
        add("Country", "ca", json!({"code": "CA"})),
        add(
            "Publisher",
            "p",
            json!({"name":"P", "_countryID":m::r("uk")}),
        ),
        add(
            "Publisher",
            "q",
            json!({"name":"Q", "_countryID":m::r("ca")}),
        ),
    ];
    for (title, author, publisher) in [("x", "A", "p"), ("y", "A", "q"), ("z", "B", "q")] {
        actions.push(add(
            "posts",
            title,
            json!({
                "title":title, "_authorID":m::r(author), "_publisherID":m::r(publisher),
                "metadata":{"author":{"posts":{"title":title}}}
            }),
        ));
    }
    actions
}

fn posts(predicate: &str, projection: &str, expected: Value) {
    let mut actions = library();
    actions.push(
        Request {
            request: format!(
                "{{ users {{ _docID posts(filter: {{{predicate}}}) {{ {projection} }} }} }}"
            )
            .into(),
            expected_data: json!({"users":m::unordered(json!([
                {"_docID":m::r("A"), "posts":m::unordered(expected)},
                {"_docID":m::r("B"), "posts":[]}
            ]))}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.child-filter-paths")]
fn sibling_match() {
    posts(
        r#"author: {posts: {title: {_eq: "x"}}}"#,
        "title",
        json!([{"title":"x"}, {"title":"y"}]),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.child-filter-paths")]
fn projected_author() {
    posts(
        r#"author: {posts: {title: {_eq: "y"}}}"#,
        "title author { name }",
        json!([{"title":"x", "author":{"name":"A"}}, {"title":"y", "author":{"name":"A"}}]),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.child-filter-paths")]
fn two_author_aliases_do_not_replace_predicate_evidence() {
    posts(
        r#"author: {posts: {title: {_eq: "x"}}}"#,
        "title writer: author { name } by: author { label: name }",
        json!([
            {"title":"x", "writer":{"name":"A"}, "by":{"label":"A"}},
            {"title":"y", "writer":{"name":"A"}, "by":{"label":"A"}}
        ]),
    );
}

const BY_A: &str =
    r#"_or: [{author: {name: {_eq: "A"}}}, {author: {posts: {title: {_eq: "missing"}}}}]"#;

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.child-filter-paths")]
fn shared_filter_counts_before_projecting_the_author() {
    let mut actions = library();
    for (fields, rows) in [
        ("title", json!([{"title":"x"}, {"title":"y"}])),
        (
            "title author { label: name }",
            json!([
                {"title":"x","author":{"label":"A"}},
                {"title":"y","author":{"label":"A"}}
            ]),
        ),
        (
            "title writer: author { label: name } by: author { name }",
            json!([
                {"title":"x","writer":{"label":"A"},"by":{"name":"A"}},
                {"title":"y","writer":{"label":"A"},"by":{"name":"A"}}
            ]),
        ),
    ] {
        actions.push(
            Request {
                request: format!(
                    "{{ users(order: {{name: ASC}}) {{
                    name posts(filter: {{{BY_A}}}) {{ {fields} }}
                    total: COUNT(posts: {{filter: {{{BY_A}}}}})
                    page: COUNT(posts: {{filter: {{{BY_A}}}, offset: 1, limit: 1}})
                }} }}"
                )
                .into(),
                expected_data: json!({"users":[
                    {"name":"A","posts":m::unordered(rows),"total":2,"page":1},
                    {"name":"B","posts":[],"total":0,"page":0}
                ]}),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.child-filter-paths")]
fn inherited_author_filter_keeps_its_private_input() {
    let mut actions = library();
    actions.push(
        Request {
            request: format!(
                r#"{{ users(filter: {{posts: {{author: {{name: {{_eq:"A"}}}}}}}}) {{
                name posts(filter: {{{BY_A}}}) {{ title }}
            }} }}"#
            )
            .into(),
            expected_data: json!({"users":[
                {"name":"A","posts":m::unordered(json!([{"title":"x"},{"title":"y"}]))}
            ]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.child-filter-paths")]
fn noncyclic_path() {
    posts(
        r#"publisher: {country: {code: {_eq: "GB"}}}"#,
        "title",
        json!([{"title":"x"}]),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.child-filter-paths")]
fn json_property() {
    posts(
        r#"metadata: {author: {posts: {title: {_eq: "y"}}}}"#,
        "title",
        json!([{"title":"y"}]),
    );
}

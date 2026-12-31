use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};
use testo::action::ActionInstance;

type Action = ActionInstance<Actions>;

fn add(collection: &str, key: &str, fields: Value) -> Action {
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

fn books() -> Vec<Action> {
    vec![
        AddCollection {
            sdl: "type Book { name: String genre: String author: Author }
                  type Author { name: String age: Int published: [Book] }"
                .into(),
            ..Default::default()
        }
        .into(),
        add("Author", "a", json!({"name":"Sam", "age":30})),
        add("Author", "b", json!({"name":"Sam", "age":50})),
        add(
            "Book",
            "a1",
            json!({"name":"a1", "genre":"history", "_authorID":m::r("a")}),
        ),
        add(
            "Book",
            "a2",
            json!({"name":"a2", "genre":"fiction", "_authorID":m::r("a")}),
        ),
        add(
            "Book",
            "b1",
            json!({"name":"b1", "genre":"history", "_authorID":m::r("b")}),
        ),
        add("Book", "u", json!({"name":"unlinked", "genre":"history"})),
    ]
}

fn groups(keys: &str, selection: &str, expected: Value) -> Action {
    Request {
        request: format!("{{ Book(groupBy: [{keys}]) {{ {selection} }} }}").into(),
        expected_data: json!({"Book": m::unordered(expected)}),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.query.group.relation-identity")]
fn author_projection_does_not_change_membership() {
    let mut actions = books();
    let a = m::unordered(json!([{"name":"a1"}, {"name":"a2"}]));
    let b = json!([{"name":"b1"}]);
    let unlinked = json!([{"name":"unlinked"}]);
    for key in ["author", "_authorID"] {
        actions.push(groups(
            key,
            "author { name } GROUP { name }",
            json!([
                {"author":{"name":"Sam"}, "GROUP":a},
                {"author":{"name":"Sam"}, "GROUP":b},
                {"author":null, "GROUP":unlinked}
            ]),
        ));
        actions.push(groups(
            key,
            "GROUP { name }",
            json!([{"GROUP":a}, {"GROUP":b}, {"GROUP":unlinked}]),
        ));
        actions.push(groups(
            key,
            "author { name _docID } GROUP { name }",
            json!([
                {"author":{"name":"Sam", "_docID":m::r("a")}, "GROUP":a},
                {"author":{"name":"Sam", "_docID":m::r("b")}, "GROUP":b},
                {"author":null, "GROUP":unlinked}
            ]),
        ));
        actions.push(groups(
            key,
            "_authorID GROUP { name }",
            json!([
                {"_authorID":m::r("a"), "GROUP":a},
                {"_authorID":m::r("b"), "GROUP":b},
                {"_authorID":null, "GROUP":unlinked}
            ]),
        ));
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.group.relation-identity")]
fn simple_groups_can_hide_or_alias_the_id() {
    let mut actions = books();
    for key in ["author", "_authorID"] {
        actions.push(groups(
            key,
            "writer: _authorID",
            json!([{"writer":m::r("a")}, {"writer":m::r("b")}, {"writer":null}]),
        ));
        actions.push(groups(
            &format!("genre, {key}"),
            "genre",
            json!([
                {"genre":"history"}, {"genre":"history"}, {"genre":"history"}, {"genre":"fiction"}
            ]),
        ));
        actions.push(groups(
            key,
            "n: COUNT(GROUP: {})",
            json!([{"n":2}, {"n":1}, {"n":1}]),
        ));
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.group.relation-identity")]
fn multipart_groups_preserve_relation_and_member_aliases() {
    let mut actions = books();
    actions.push(groups(
        "author, genre",
        "writer: author { name } genre members: GROUP { name }",
        json!([
            {"writer":{"name":"Sam"}, "genre":"history", "members":[{"name":"a1"}]},
            {"writer":{"name":"Sam"}, "genre":"fiction", "members":[{"name":"a2"}]},
            {"writer":{"name":"Sam"}, "genre":"history", "members":[{"name":"b1"}]},
            {"writer":null, "genre":"history", "members":[{"name":"unlinked"}]}
        ]),
    ));
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.group.relation-identity")]
fn reverse_author_id_is_available_without_a_projection() {
    let mut actions = vec![
        AddCollection {
            sdl: "type Book { name: String genre: String author: Author }
                  type Author { name: String published: Book @primary }"
                .into(),
            ..Default::default()
        }
        .into(),
        add("Book", "x", json!({"name":"first", "genre":"fiction"})),
        add("Book", "y", json!({"name":"second", "genre":"fiction"})),
        add(
            "Author",
            "a",
            json!({"name":"Sam", "_publishedID":m::r("x")}),
        ),
        add(
            "Author",
            "b",
            json!({"name":"Sam", "_publishedID":m::r("y")}),
        ),
    ];
    for key in ["author", "_authorID"] {
        actions.push(groups(
            key,
            "GROUP { name }",
            json!([{"GROUP":[{"name":"first"}]}, {"GROUP":[{"name":"second"}]}]),
        ));
        actions.push(groups(
            &format!("{key}, genre"),
            "genre",
            json!([{"genre":"fiction"}, {"genre":"fiction"}]),
        ));
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

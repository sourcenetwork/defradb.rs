use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn duplicate_mutations_are_refused_before_writing() {
    let inline = format!(
        "{{ User {{ {} name {} }} }}",
        "... on User { ".repeat(33),
        "}".repeat(33)
    );
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type User { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation M { one: add_User(input: {name: "a"}) { name } }
                    mutation M { two: add_User(input: {name: "b"}) { name } }
                    query Kind { __typename }"#
                    .into(),
                operation_name: Some("M".into()),
                expected_error: Some("introspection error: operation M is defined twice".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation M { add_User(input: {name: "a"}) { _docID @export(as: "id") } }
                    mutation M { add_User(input: {name: "b"}) { _docID } }"#
                        .into(),
                operation_name: Some("M".into()),
                expected_error: Some("introspection error: operation M is defined twice".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    "{ User { ...A } } fragment A on User { name } fragment A on User { ...A }"
                        .into(),
                expected_error: Some("introspection error: fragment A is defined twice".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ User { name } }".into(),
                expected_data: json!({"User": []}),
                ..Default::default()
            }
            .into(),
            Request {
                request: inline.into(),
                expected_data: json!({"User": []}),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation M {
                    one: add_User(input: {name: "a"}) { name }
                    two: add_User(input: {name: "b"}) { name }
                } query Kind { __typename }"#
                    .into(),
                operation_name: Some("M".into()),
                expected_data: json!({"one": [{"name": "a"}], "two": [{"name": "b"}]}),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn shared_root_fragments_are_bounded() {
    let mut query =
        "query Read { ...F0 alias: User { _docID } } query Kind { __typename }".to_string();
    for index in 0..8 {
        query.push_str(&format!(
            " fragment F{index} on Query {{ ...F{} ...F{} }}",
            index + 1,
            index + 1
        ));
    }
    query.push_str(" fragment F8 on Query { User { _docID } }");
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type User { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: query.into(),
                operation_name: Some("Read".into()),
                expected_data: json!({"User": [], "alias": []}),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn nested_fragments_keep_each_aliased_parent() {
    let author = json!({"name": "Author", "first": {"name": "Book"}, "second": {"name": "Book"}});
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Book { name: String author: Author } type Author { name: String published: Book @primary }".into(),
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"name": "Book"})),
                common: Common { capture: captures([("book", "/docID")]), ..Default::default() },
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "Author", "_publishedID": m::r("book")})),
                ..Default::default()
            }.into(),
            Request {
                request: "query Read { left: Author { ...A ...A } right: Author { ...A } } query Kind { __typename }
                    fragment A on Author { name first: published { ...B ...B } second: published { ...B } }
                    fragment B on Book { ...C ...C } fragment C on Book { name }".into(),
                operation_name: Some("Read".into()),
                expected_data: json!({"left": [author.clone()], "right": [author]}),
                ..Default::default()
            }.into(),
            Request {
                request: r#"query Read { Author { published(limit: "bad") { name } ...Missing } } query Kind { __typename }"#.into(),
                operation_name: Some("Read".into()),
                expected_error: Some("parse error: expected integer value".into()),
                ..Default::default()
            }.into(),
            Request {
                request: r#"query Read { Author { ...Missing published(limit: "bad") { name } } } query Kind { __typename }"#.into(),
                operation_name: Some("Read".into()),
                expected_error: Some("parse error: Unknown fragment \"Missing\".".into()),
                ..Default::default()
            }.into(),
        ])
    }.execute();
}

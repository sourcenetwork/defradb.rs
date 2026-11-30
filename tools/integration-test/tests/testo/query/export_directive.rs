use integration_test::actions::{Actions, AddCollection, Request, TxnBegin, TxnCommit};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

fn request(query: &str, data: Value) -> Request {
    Request {
        request: query.into(),
        expected_data: data,
        ..Default::default()
    }
}

fn failure(query: &str, error: &str) -> Request {
    Request {
        expected_error: Some(error.into()),
        ..request(query, Value::Null)
    }
}

fn run(actions: Vec<Actions>) {
    let mut scenario = TestCase::from_actions(
        [AddCollection {
            sdl: "type Book { title: String tags: [String] edition: Int }".into(),
            ..Default::default()
        }
        .into()]
        .into_iter()
        .chain(actions)
        .collect(),
    );
    scenario.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    scenario.execute();
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn exports_projected_aliases_to_later_query_fields() {
    run(vec![
        request(
            r#"mutation { add_Book(input: {title: "A", tags: ["one", "two"]}) { title } }"#,
            json!({"add_Book":[{"title":"A"}]}),
        )
        .into(),
        Request {
            variables: Some(json!({"title":"ignored"})),
            ..request(
                r#"query Chosen($title: String! = "default") {
                    first: Book(limit: 1) { ...Exported }
                    second: Book(filter: {title: {_eq: $title}}) { title }
                }
                fragment Exported on Book { aliased: title @export(as: "title") }"#,
                json!({"first":[{"aliased":"A"}],"second":[{"title":"A"}]}),
            )
        }
        .into(),
        failure(
            r#"query ($title: String!) { Book(filter: {title: {_eq: $title}}) { title } }"#,
            r#"Variable "$title" of required type "String!" was not provided."#,
        )
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn mutations_see_their_own_exported_writes() {
    run(vec![request(
        r#"mutation ($id: ID!) {
        add_Book(input: {title: "new"}) { ...NewBook }
        update_Book(docID: $id, input: {title: "updated"}) { title }
    }
    fragment NewBook on Book { _docID @export(as: "id") }"#,
        json!({
            "add_Book": [{"_docID":integration_test::m::doc_id()}],
            "update_Book": [{"title":"updated"}]
        }),
    )
    .into()]);
}

const FAILING_MUTATION: &str = r#"mutation {
    add_Book(input: [{title: "A"}, {title: "B"}]) { title @export(as: "title") }
    other: add_Book(input: {title: $title}) { title }
}"#;

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn ambiguous_exports_roll_back_the_whole_mutation() {
    run(vec![
        failure(
            FAILING_MUTATION,
            r#"@export "title" expected exactly one value, found 2"#,
        )
        .into(),
        request("{ Book { title } }", json!({"Book":[]})).into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn ambiguous_exports_roll_back_only_the_explicit_statement() {
    run(vec![
        TxnBegin::default().into(),
        Request {
            txn: Some(0),
            ..request(
                r#"mutation { add_Book(input: {title: "kept"}) { title } }"#,
                json!({"add_Book":[{"title":"kept"}]}),
            )
        }
        .into(),
        Request {
            txn: Some(0),
            ..failure(
                FAILING_MUTATION,
                r#"@export "title" expected exactly one value, found 2"#,
            )
        }
        .into(),
        TxnCommit::default().into(),
        request("{ Book { title } }", json!({"Book":[{"title":"kept"}]})).into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn rejects_empty_malformed_duplicate_and_forward_exports() {
    run(vec![
        failure(
            r#"{ Book { title @export(as: "x") } }"#,
            r#"@export "x" expected exactly one value, found 0"#,
        )
        .into(),
        failure(
            r#"{ Book { title @export(as: "with spaces") } }"#,
            r#"@export requires as: "variableName""#,
        )
        .into(),
        failure(
            r#"{ Book { title @export(as: "x") tags @export(as: "x") } }"#,
            r#"@export variable "$x" is declared more than once"#,
        )
        .into(),
        failure(
            r#"{ Book(filter: {title: {_eq: $x}}) { title @export(as: "x") } }"#,
            r#"@export variable "$x" must be produced by an earlier root field"#,
        )
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn preserves_list_and_null_values() {
    run(vec![request(
        r#"mutation {
            first: add_Book(input: {tags: ["one", "two"]}) {
                title @export(as: "title")
                tags @export(as: "tags")
            }
            second: add_Book(input: {title: $title, tags: $tags, edition: 2}) { title tags }
        }"#,
        json!({
            "first":[{"title":null,"tags":["one","two"]}],
            "second":[{"title":null,"tags":["one","two"]}]
        }),
    )
    .into()]);
}

use integration_test::actions::{AddCollection, Request, TxnBegin, TxnDiscard};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.query.variables.allowed-position")]
fn mistyped_variables_are_rejected() {
    let cases = [
        ("query($ids: [String!]!) { _commits(docID: $ids) { cid } }", "ids", "[String!]!", "[ID!]"),
        ("mutation($id: ID) { first: add_User(input: {name: \"must not be written\"}) { name } second: delete_User(docID: $id) { _docID } }", "id", "ID", "[ID!]"),
        ("mutation($n: Int) { add_User(encryptFields: $n, input: {name: \"x\"}) { name } }", "n", "Int", "[UserExplicitField!]"),
        ("mutation($n: Int) { upsert_User(filter: $n, add: {name: \"x\"}, update: {name: \"y\"}) { name } }", "n", "Int", "UserFilterArg!"),
        ("mutation($n: Int) { upsert_User(filter: {}, add: $n, update: {name: \"y\"}) { name } }", "n", "Int", "UserMutationInputArg!"),
        ("mutation($n: Int) { upsert_User(filter: {}, add: {name: \"x\"}, update: $n) { name } }", "n", "Int", "UserMutationInputArg!"),
        ("mutation($id: ID) { truncate_User(docID: $id) }", "id", "ID", "[ID!]"),
        (
            "query($n: String) { __type(name: $n) { name } }",
            "n",
            "String",
            "String!",
        ),
        (
            "query($n: Int) { __type(name: $n) { name } }",
            "n",
            "Int",
            "String!",
        ),
        (
            "subscription($id: ID) { User(docID: $id) { name age } }",
            "id",
            "ID",
            "[ID!]",
        ),
        (
            "query($id: ID) { User(docID: $id) { name } }",
            "id",
            "ID",
            "[ID!]",
        ),
        (
            "query($id: ID) { User(cid: $id) { name } }",
            "id",
            "ID",
            "[ID!]",
        ),
        (
            "query($n: String) { User(limit: $n) { name } }",
            "n",
            "String",
            "Int",
        ),
        (
            "query($n: Boolean) { User(offset: $n) { name } }",
            "n",
            "Boolean",
            "Int",
        ),
        (
            "query($n: Int) { User(filter: {name: {_eq: $n}}) { name } }",
            "n",
            "Int",
            "String",
        ),
        (
            "query($id: [ID]) { User(docID: $id) { name } }",
            "id",
            "[ID]",
            "[ID!]",
        ),
        (
            "query($n: Int) { User(filter: $n) { name } }",
            "n",
            "Int",
            "UserFilterArg",
        ),
        (
            "query($n: Int) { User(order: {name: $n}) { name } }",
            "n",
            "Int",
            "Ordering",
        ),
        (
            "query($n: String) { User(groupBy: $n) { name } }",
            "n",
            "String",
            "[UserField!]",
        ),
        (
            "query($n: Int) { User(showDeleted: $n) { name } }",
            "n",
            "Int",
            "Boolean",
        ),
        (
            "query($n: String) { User(filter: {age: {_in: [$n]}}) { name } }",
            "n",
            "String",
            "Int",
        ),
        (
            "query($n: String) { ...Users } fragment Users on Query { User(limit: $n) { name } }",
            "n",
            "String",
            "Int",
        ),
        (
            "query($n: String) { ... on Query { User(limit: $n) { name } } }",
            "n",
            "String",
            "Int",
        ),
        (
            "query($n: String) { _commits(limit: $n) { cid } }",
            "n",
            "String",
            "Int",
        ),
        (
            "mutation($n: Int) { add_User(input: $n) { name } }",
            "n",
            "Int",
            "[UserMutationInputArg!]",
        ),
        (
            "mutation($n: Int) { update_User(input: {name: $n}) { name } }",
            "n",
            "Int",
            "String",
        ),
        (
            "mutation($id: ID) { delete_User(docID: $id) { _docID } }",
            "id",
            "ID",
            "[ID!]",
        ),
        (
            "mutation($n: Int) { add_User(encrypt: $n, input: {name: \"x\"}) { name } }",
            "n",
            "Int",
            "Boolean",
        ),
    ];
    let actions = rejections(&cases);
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// The `docID` spellings only this node's parser takes (`_documentArrivals`
/// and the `docIDs`/`_docIDs` aliases) are checked as `docID`. Go has none of
/// them, so these run on the Rust clients only.
#[test]
#[mantra_macros::req_test("defra.query.variables.allowed-position")]
fn doc_id_spellings_are_checked_as_doc_id() {
    let cases = [
        (
            "query($id: ID) { _documentArrivals(collection: \"User\", docIDs: $id) { entries { docID } } }",
            "id",
            "ID",
            "[ID!]",
        ),
        (
            "query($id: ID) { User(docIDs: $id) { name } }",
            "id",
            "ID",
            "[ID!]",
        ),
        (
            "query($id: ID) { _commits(docIDs: $id) { cid } }",
            "id",
            "ID",
            "[ID!]",
        ),
        (
            "mutation($id: ID) { delete_User(_docIDs: $id) { _docID } }",
            "id",
            "ID",
            "[ID!]",
        ),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(rejections(&cases))
    }
    .execute();
}

/// Each case's request is refused with the GraphQL variable-position error,
/// and none of them writes a document.
fn rejections(cases: &[(&str, &str, &str, &str)]) -> Vec<integration_test::actions::Actions> {
    let mut actions = vec![AddCollection {
        sdl: "type User { name: String age: Int }".into(),
        ..Default::default()
    }
    .into()];
    for &(request, variable, declared, expected) in cases {
        actions.push(Request {
            request: request.into(),
            variables: Some(if variable == "id" && declared == "ID" {
                json!({"id": "bae-test"})
            } else {
                json!({(variable): null})
            }),
            expected_error: Some(format!(
                "Variable \"${variable}\" of type \"{declared}\" used in position expecting type \"{expected}\"."
            )),
            ..Default::default()
        }.into());
    }
    actions.push(
        Request {
            request: "{ User { name } }".into(),
            expected_data: json!({"User": []}),
            ..Default::default()
        }
        .into(),
    );
    actions
}

#[test]
#[mantra_macros::req_test("defra.query.variables.allowed-position")]
fn compatible_variable_wrappers_are_accepted() {
    let actions = vec![
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }.into(),
        Request {
            request: "query($ids: [ID!]!) { _commits(docID: $ids) { cid } }".into(),
            variables: Some(json!({"ids": []})),
            expected_data: json!({"_commits": []}),
            ..Default::default()
        }.into(),
        Request {
            request: "query($n: String = \"User\") { __type(name: $n) { name } }".into(),
            expected_data: json!({"__type": {"name": "User"}}),
            ..Default::default()
        }.into(),
        Request {
            request: "query($ids: [ID!]!, $limit: Int = 1, $offset: Int!) { User(docID: $ids, limit: $limit, offset: $offset) { name } }".into(),
            variables: Some(json!({"ids": [], "offset": 0})),
            expected_data: json!({"User": []}),
            ..Default::default()
        }.into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn reject_in_explicit_transaction(id: &'static str, request: &str) {
    let actions = vec![
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        TxnBegin::default().into(),
        Request {
            txn: Some(0),
            request: request.into(),
            variables: Some(json!({"id": "bae-test"})),
            expected_error: Some(
                "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\".".into(),
            ),
            ..Default::default()
        }
        .into(),
        Request {
            txn: Some(0),
            request: "{ User { name } }".into(),
            expected_data: json!({"User": []}),
            ..Default::default()
        }
        .into(),
        TxnDiscard::default().into(),
    ];
    TestCase {
        id,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.variables.allowed-position")]
fn explicit_transaction_rejects_mistyped_query_variables() {
    reject_in_explicit_transaction(
        integration_test::scenario_id!(),
        "query($id: ID) { User(docID: $id) { name } }",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.variables.allowed-position")]
fn explicit_transaction_rejects_mistyped_mutation_variables() {
    reject_in_explicit_transaction(
        integration_test::scenario_id!(),
        "mutation($id: ID) { delete_User(docID: $id) { _docID } }",
    );
}

#[test]
#[mantra_macros::req_test("defra.query.variables.allowed-position")]
fn syntax_errors_keep_the_graphql_prefix() {
    let mut actions = vec![AddCollection {
        sdl: "type User { name: String }".into(),
        ..Default::default()
    }
    .into()];
    for (request, variables) in [
        (
            "query($n: Int) { User(limit: $n) { name } ",
            json!({"n": 1}),
        ),
        (
            "mutation($id: [ID!]) { delete_User(docID: $id) { } }",
            json!({"id": []}),
        ),
    ] {
        actions.push(
            Request {
                request: request.into(),
                variables: Some(variables),
                expected_error: Some("Syntax Error GraphQL".into()),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.variables.allowed-position")]
fn directives_and_skipped_selections_are_checked() {
    let actions = vec![
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query($skip: String) { User @skip(if: $skip) { name } }".into(),
            variables: Some(json!({"skip": "true"})),
            expected_error: Some(
                "Variable \"$skip\" of type \"String\" used in position expecting type \"Boolean!\"."
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query($id: ID) { User(docID: $id) @skip(if: true) { name } }".into(),
            variables: Some(json!({"id": "bae-test"})),
            expected_error: Some(
                "Variable \"$id\" of type \"ID\" used in position expecting type \"[ID!]\".".into(),
            ),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.variables.allowed-position")]
fn native_introspection_checks_supplied_values_in_declaration_order() {
    let mut actions = vec![AddCollection {
        sdl: "type User { name: String }".into(),
        ..Default::default()
    }
    .into()];
    for value in [json!(null), json!("bad")] {
        actions.push(
            Request {
                request:
                    "query($x: Int!, $y: Int!) { __typename User(limit: $x, offset: $y) { name } }"
                        .into(),
                variables: Some(json!({"x":value, "y": "bad"})),
                expected_error: Some(
                    r#"introspection error: Variable "$x" has an invalid value for type "Int!"."#
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: "query($x: Int!) { __typename User(limit: $x) { nope } }".into(),
            variables: Some(json!({"x":"bad"})),
            expected_error: Some(r#"Unknown field "nope" on type "User"."#.into()),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

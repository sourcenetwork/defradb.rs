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

fn run(id: &'static str, actions: Vec<Actions>) {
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
    scenario.id = id;
    scenario.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    scenario.execute();
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn exports_projected_aliases_to_later_query_fields() {
    run(
        integration_test::scenario_id!(),
        vec![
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
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn mutations_see_their_own_exported_writes() {
    run(
        integration_test::scenario_id!(),
        vec![request(
            r#"mutation ($id: ID!) {
        add_Book(input: {title: "new"}) { ...NewBook }
        update_Book(docID: [$id], input: {title: "updated"}) { title }
    }
    fragment NewBook on Book { _docID @export(as: "id") }"#,
            json!({
                "add_Book": [{"_docID":integration_test::m::doc_id()}],
                "update_Book": [{"title":"updated"}]
            }),
        )
        .into()],
    );
}

const FAILING_MUTATION: &str = r#"mutation {
    add_Book(input: [{title: "A"}, {title: "B"}]) { title @export(as: "title") }
    other: add_Book(input: {title: $title}) { title }
}"#;

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn ambiguous_exports_roll_back_the_whole_mutation() {
    run(
        integration_test::scenario_id!(),
        vec![
            failure(
                FAILING_MUTATION,
                r#"@export "title" expected exactly one value, found 2"#,
            )
            .into(),
            request("{ Book { title } }", json!({"Book":[]})).into(),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn ambiguous_exports_roll_back_only_the_explicit_statement() {
    run(
        integration_test::scenario_id!(),
        vec![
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
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn rejects_empty_malformed_duplicate_and_forward_exports() {
    run(
        integration_test::scenario_id!(),
        vec![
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
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.export")]
fn preserves_list_and_null_values() {
    run(
        integration_test::scenario_id!(),
        vec![request(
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
        .into()],
    );
}

/// A NAC admin's DAC bypass holds for an `@export` mutation as for a plain
/// one, in autocommit on every client.
#[test]
#[mantra_macros::req_test("defra.request.export")]
fn an_export_mutation_keeps_the_nac_admins_dac_bypass() {
    use integration_test::actions::{AddDACPolicy, AddDoc, AddNACActorRelationship, Close, Start};
    use integration_test::scenario::{captures, Common, Text};

    let seed = |identity: u64| Common {
        identity_seed: Some(identity),
        ..Default::default()
    };
    let update = |name: &str, export: &str| -> Actions {
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_Users(docID: ""#),
                Text::reference("doc0"),
                Text::from(format!(
                    r#"", input: {{name: "{name}"}}) {{ name{export} }} }}"#
                )),
            ]),
            expected_data: json!({ "update_Users": [{ "name": name }] }),
            common: seed(2),
            ..Default::default()
        }
        .into()
    };
    let mut scenario = TestCase::from_actions(vec![
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: r#"
description: A Policy
name: Test Policy
resources:
- name: users
  permissions:
  - expr: reader
    name: delete
  - expr: reader
    name: read
  - expr: reader
    name: update
  relations:
  - name: reader
    types:
    - actor
"#
            .into(),
            expected_data: json!({ "policyID": integration_test::m::nonempty_string() }),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("policy0", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy0"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "admin".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "owner" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("doc0", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        update("plain", ""),
        update("exported", r#" @export(as: "n")"#),
    ]);
    scenario.id = integration_test::scenario_id!();
    scenario.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    scenario.execute();
}

/// Over HTTP, a node without P2P has no `encrypted_<Collection>` fields, and
/// an `@export` block that reads one is refused as a plain query is.
#[test]
#[mantra_macros::req_test("defra.request.export")]
fn an_export_block_reading_an_encrypted_root_is_refused_without_p2p() {
    let mut scenario = TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Book { title: String }".into(),
            ..Default::default()
        }
        .into(),
        failure(
            r#"query { encrypted_Book { docIDs @export(as: "ids") } }"#,
            r#"Cannot query field "encrypted_Book" on type "Query"."#,
        )
        .into(),
    ]);
    scenario.id = integration_test::scenario_id!();
    scenario.client_types = Some(&[ClientType::RustHttp, ClientType::Cli]);
    scenario.execute();
}

/// An unaliased `create_` field answers under its `add_` name, and the
/// export reads it there; a named fragment spread twice in a mutation runs
/// once; a field under a cursor's `_pageInfo` is read under its own name;
/// a truncate cannot be exported.
#[test]
#[mantra_macros::req_test("defra.request.export")]
fn exports_read_the_keys_the_response_uses() {
    run(integration_test::scenario_id!(), vec![
        request(
            r#"mutation ($id: ID!) {
                create_Book(input: {title: "c"}) { _docID @export(as: "id") }
                update_Book(docID: [$id], input: {title: "u"}) { title }
            }"#,
            json!({
                "add_Book": [{"_docID": integration_test::m::doc_id()}],
                "update_Book": [{"title": "u"}]
            }),
        )
        .into(),
        request(
            r#"mutation { ...Write ...Write }
            fragment Write on Mutation { add_Book(input: {title: "f"}) { title @export(as: "t") } }"#,
            json!({"add_Book": [{"title": "f"}]}),
        )
        .into(),
        request(
            r#"query { Book(filter: {title: {_eq: "f"}}) { title } }"#,
            json!({"Book": [{"title": "f"}]}),
        )
        .into(),
        request(
            r#"query {
                _cursor { Book(first: 1) { title } _pageInfo { more: hasNext @export(as: "more") } }
            }"#,
            json!({"_cursor": {"Book": integration_test::m::length(1), "_pageInfo": {"hasNext": true}}}),
        )
        .into(),
        failure(
            r#"mutation { truncate_Book @export(as: "done") }"#,
            "@export cannot be used with a truncate mutation",
        )
        .into(),
    ]);
}

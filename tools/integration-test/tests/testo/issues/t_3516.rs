//! WASM-backed function fields in GraphQL queries.

use integration_test::actions::shared::{IndexField, IndexSpec, Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddLens, AddView, ConnectPeers, GetCollections, NewIndex,
    NewNode, RefreshViews, Request, SetActiveCollectionVersion, SyncCollectionVersions, SyncDocs,
    TxnBegin, TxnCommit, UpdateDoc,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn users_with_functions(display_transform: Text, score_transform: Text) -> Text {
    Text::concat([
        Text::Plain("type Users { name: String displayName: String @function(transform: \"".into()),
        display_transform,
        Text::Plain("\") score: Int @function(transform: \"".into()),
        score_transform,
        Text::Plain("\") }".into()),
    ])
}

#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn function_fields_are_available_to_selection_filter_and_order() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "displayName", "src": "name" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("copy", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "score", "value": 7 }),
                        path: "bin/lenses/set-default.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("score", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: users_with_functions(Text::reference("copy"), Text::reference("score")),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Grace" })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users(order: {displayName: ASC}) { name displayName } }".into(),
                expected_data: json!({
                    "Users": [
                        { "name": "Ada", "displayName": "Ada" },
                        { "name": "Grace", "displayName": "Grace" }
                    ]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    "query { Users(filter: {displayName: {_eq: \"Grace\"}}) { name displayName } }"
                        .into(),
                expected_data: json!({
                    "Users": [{ "name": "Grace", "displayName": "Grace" }]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { SUM(Users: {field: score}) }".into(),
                expected_data: json!({ "SUM": 14 }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.function.write")]
fn function_fields_require_registered_transforms_and_are_read_only() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: users_with_functions(
                    Text::Plain(
                        "bafyreiabmrtgxy5dgotuc53gfaamuqhlzugyeetzbuv7s3x6ufmlr5ylga".into(),
                    ),
                    Text::Plain(
                        "bafyreiabmrtgxy5dgotuc53gfaamuqhlzugyeetzbuv7s3x6ufmlr5ylga".into(),
                    ),
                ),
                expected_error: Some(
                    "lens CID not found: bafyreiabmrtgxy5dgotuc53gfaamuqhlzugyeetzbuv7s3x6ufmlr5ylga"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "displayName", "src": "name" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("copy", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "score", "value": 7 }),
                        path: "bin/lenses/set-default.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("score", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: users_with_functions(Text::reference("copy"), Text::reference("score")),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada", "displayName": "written" })),
                expected_error: Some("cannot write function field. Name: displayName".into()),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                common: Common {
                    capture: captures([("ada", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("ada"),
                doc_map: json!({ "displayName": "written" }),
                expected_error: Some("cannot write function field. Name: displayName".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Users(input: {displayName: "x"}) { name } }"#.into(),
                expected_error: Some("cannot write function field. Name: displayName".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { __type(name: "UsersMutationInputArg") { inputFields { name } } }"#
                    .into(),
                expected_data: json!({
                    "__type": {
                        "inputFields": integration_test::m::not(integration_test::m::contains(
                            json!([{ "name": "displayName" }])
                        )),
                    },
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A function field stores nothing, so no index may name it: not a
/// type-level `@index`, not a field-level index's `includes`, and not an
/// index created later.
#[test]
#[mantra_macros::req_test("defra.query.function.write")]
fn function_fields_cannot_be_indexed() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "displayName", "src": "name" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("copy", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain("type Indexed @index(includes: [{field: \"displayName\"}]) { name: String displayName: String @function(transform: \"".into()),
                    Text::reference("copy"),
                    Text::Plain("\") }".into()),
                ]),
                expected_error: Some(
                    "@function cannot be combined with storage directives. Field: Indexed.displayName"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain("type Covered { name: String @index(includes: [{field: \"displayName\"}]) displayName: String @function(transform: \"".into()),
                    Text::reference("copy"),
                    Text::Plain("\") }".into()),
                ]),
                expected_error: Some(
                    "@function cannot be combined with storage directives. Field: Covered.displayName"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain("type Users { name: String displayName: String @function(transform: \"".into()),
                    Text::reference("copy"),
                    Text::Plain("\") }".into()),
                ]),
                ..Default::default()
            }
            .into(),
            NewIndex {
                collection: "Users".into(),
                index: IndexSpec {
                    name: "users_display_idx".into(),
                    fields: vec![IndexField {
                        name: "displayName".into(),
                        descending: false,
                    }],
                    ..Default::default()
                },
                expected_error: Some("cannot index function field. Name: displayName".into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.function_is_kept")]
fn a_function_transform_synced_with_its_collection_version_answers_on_the_peer() {
    let on = |node: &str| Common {
        node: Some(node.into()),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "displayName", "src": "name" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("copy", "/lensID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "score", "value": 7 }),
                        path: "bin/lenses/set-default.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("score", "/lensID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: users_with_functions(Text::reference("copy"), Text::reference("score")),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([("version", "/collections/0/VersionID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            SyncCollectionVersions {
                version_ids: vec![Text::reference("version")],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("version"),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            SyncDocs {
                collection: "Users".into(),
                doc_ids: vec![Text::reference("doc")],
                concurrency: 1,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name displayName } }".into(),
                expected_data: json!({ "Users": [{ "name": "Ada", "displayName": "Ada" }] }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A lens that copies `src` into `dst`, captured as `name`.
fn copy_lens(name: &str, dst: &str, src: &str) -> Actions {
    AddLens {
        lens: Lens {
            lenses: Some(vec![LensModule {
                arguments: json!({ "dst": dst, "src": src }),
                path: "bin/lenses/copy.wasm".into(),
            }]),
        },
        common: Common {
            capture: captures([(name, "/lensID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// `type Users { <fields> }` with the `copy` lens captured as `lens` spliced
/// in where `fields` says `{lens}`.
fn users(fields: &str) -> Actions {
    let (before, after) = fields.split_once("{lens}").unwrap();
    AddCollection {
        sdl: Text::concat([
            Text::Plain(format!("type Users {{ {before}")),
            Text::reference("lens"),
            Text::Plain(format!("{after} }}")),
        ]),
        ..Default::default()
    }
    .into()
}

/// A transform output that does not fit the field's declared kind is a query
/// error naming the field and the mismatch, never a coerced or null value.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_transform_output_that_misfits_the_kind_is_a_query_error() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "score", "name"),
            users(r#"name: String score: Int @function(transform: "{lens}")"#),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name score } }".into(),
                expected_error: Some(
                    r#"function field score returned "Ada", which does not fit its declared type Int"#
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A materialized view over a function field caches the computed value.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_materialized_view_caches_function_fields() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            users(r#"name: String displayName: String @function(transform: "{lens}")"#),
            AddView {
                query: "Users { name displayName }".into(),
                sdl: "type UserView @materialized(if: true) { name: String displayName: String }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView { name displayName } }".into(),
                expected_data: json!({ "UserView": [{ "name": "Ada", "displayName": "Ada" }] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// An update's response computes function fields from the updated document,
/// an update of an unrelated field (a projected read) runs no transform on a
/// partial document and still answers the right value, and a CID read
/// computes them from the document at that CID.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn updates_and_cid_reads_answer_function_fields_of_their_document() {
    let doc = || Text::reference("ada");
    let update = |input: &str, selection: &str, data: serde_json::Value| -> Actions {
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_Users(docID: [""#),
                doc(),
                Text::Plain(format!(r#""], input: {{{input}}}) {{ {selection} }} }}"#)),
            ]),
            expected_data: json!({ "update_Users": [data] }),
            ..Default::default()
        }
        .into()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            users(r#"name: String age: Int displayName: String @function(transform: "{lens}")"#),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada", "age": 1 })),
                common: Common {
                    capture: captures([("ada", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { _version { cid } } }".into(),
                common: Common {
                    capture: captures([("first", "/data/Users/0/_version/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            update(
                r#"name: "Grace""#,
                "name displayName",
                json!({ "name": "Grace", "displayName": "Grace" }),
            ),
            update(
                "age: 2",
                "age displayName",
                json!({ "age": 2, "displayName": "Grace" }),
            ),
            Request {
                request: Text::concat([
                    Text::from(r#"query { Users(cid: ""#),
                    Text::reference("first"),
                    Text::from(r#"", docID: ""#),
                    doc(),
                    Text::from(r#"") { name displayName } }"#),
                ]),
                expected_data: json!({ "Users": [{ "name": "Ada", "displayName": "Ada" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name age displayName } }".into(),
                expected_data: json!({
                    "Users": [{ "name": "Grace", "age": 2, "displayName": "Grace" }]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// An update filtered on a function field rechecks the filter on the
/// computed value; a response naming a function field under two aliases
/// fills both; and an update inside an explicit transaction answers the
/// value computed from the document it updated.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn filtered_aliased_and_transactional_updates_answer_function_fields() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            users(r#"name: String age: Int displayName: String @function(transform: "{lens}")"#),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada", "age": 1 })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Grace", "age": 1 })),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { update_Users(filter: {displayName: {_eq: "Ada"}}, input: {age: 2}) { name age first: displayName second: displayName } }"#.into(),
                expected_data: json!({
                    "update_Users": [{ "name": "Ada", "age": 2, "first": "Ada", "second": "Ada" }]
                }),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            Request {
                request: r#"mutation { update_Users(filter: {name: {_eq: "Grace"}}, input: {name: "Hopper"}) { name displayName } }"#.into(),
                txn: Some(0),
                expected_data: json!({
                    "update_Users": [{ "name": "Hopper", "displayName": "Hopper" }]
                }),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users(order: {name: ASC}) { name age displayName } }".into(),
                expected_data: json!({
                    "Users": [
                        { "name": "Ada", "age": 2, "displayName": "Ada" },
                        { "name": "Hopper", "age": 1, "displayName": "Hopper" },
                    ]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// `query { Users ... }` expecting `error`, or `data` when `error` is None.
fn users_request(request: &str, error: Option<&str>, data: serde_json::Value) -> Actions {
    Request {
        request: request.into(),
        expected_error: error.map(Into::into),
        expected_data: data,
        ..Default::default()
    }
    .into()
}

/// A function field whose transform fails for every document fails only the
/// requests that reference it: one that selects, filters, orders, groups or
/// aggregates on it, or an update that answers it. Reads and updates that do
/// not reference it run no transform and succeed, and an update whose
/// response fails writes nothing.
#[test]
#[mantra_macros::req_test("defra.query.function.referenced")]
fn a_failing_transform_fails_only_requests_that_reference_its_field() {
    let misfit = r#"function field score returned "Ada", which does not fit its declared type Int"#;
    let update = |input: &str, selection: &str| {
        Text::concat([
            Text::from(r#"mutation { update_Users(docID: [""#),
            Text::reference("ada"),
            Text::Plain(format!(r#""], input: {{{input}}}) {{ {selection} }} }}"#)),
        ])
    };
    let mut actions = vec![
        copy_lens("lens", "score", "name"),
        users(r#"name: String age: Int score: Int @function(transform: "{lens}")"#),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Ada", "age": 1 })),
            common: Common {
                capture: captures([("ada", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        users_request(
            "query { Users(filter: {age: {_eq: 1}}, order: {name: ASC}) { n: name age } }",
            None,
            json!({ "Users": [{ "n": "Ada", "age": 1 }] }),
        ),
        Request {
            request: "query { Users { _version { cid } } }".into(),
            common: Common {
                capture: captures([("first", "/data/Users/0/_version/0/cid")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { Users(cid: ""#),
                Text::reference("first"),
                Text::from(r#"", docID: ""#),
                Text::reference("ada"),
                Text::from(r#"") { name } }"#),
            ]),
            expected_data: json!({ "Users": [{ "name": "Ada" }] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: update("age: 2", "name age"),
            expected_data: json!({ "update_Users": [{ "name": "Ada", "age": 2 }] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: update("age: 3", "age score"),
            expected_error: Some(misfit.into()),
            ..Default::default()
        }
        .into(),
        users_request(
            "query { Users { age } }",
            None,
            json!({ "Users": [{ "age": 2 }] }),
        ),
    ];
    for request in [
        "query { Users { points: score } }",
        "query { Users(filter: {score: {_eq: 1}}) { name } }",
        "query { Users(order: {score: ASC}) { name } }",
        "query { Users(groupBy: [score]) { score } }",
        "query { SUM(Users: {field: score}) }",
    ] {
        actions.push(users_request(
            request,
            Some(misfit),
            serde_json::Value::Null,
        ));
    }
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A view computes the function fields its query names, and not the others:
/// a failing transform of a field the view's query leaves out fails neither
/// a read of the view nor a refresh of a materialized one.
#[test]
#[mantra_macros::req_test("defra.query.function.referenced")]
fn a_view_computes_the_function_fields_its_query_references() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            copy_lens("misfit", "score", "name"),
            AddCollection {
                sdl: Text::concat([
                    Text::from(
                        r#"type Users { name: String displayName: String @function(transform: ""#,
                    ),
                    Text::reference("lens"),
                    Text::from(r#"") score: Int @function(transform: ""#),
                    Text::reference("misfit"),
                    Text::from(r#"") }"#),
                ]),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name displayName }".into(),
                sdl: "type UserView @materialized(if: false) { name: String displayName: String }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name displayName }".into(),
                sdl: "type CachedView @materialized(if: true) { name: String displayName: String }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                ..Default::default()
            }
            .into(),
            users_request(
                "query { UserView { name displayName } }",
                None,
                json!({ "UserView": [{ "name": "Ada", "displayName": "Ada" }] }),
            ),
            RefreshViews {
                ..Default::default()
            }
            .into(),
            users_request(
                "query { CachedView { name displayName } }",
                None,
                json!({ "CachedView": [{ "name": "Ada", "displayName": "Ada" }] }),
            ),
        ])
    }
    .execute();
}

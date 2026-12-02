//! WASM-backed function fields in GraphQL queries.

use integration_test::actions::shared::{IndexField, IndexSpec, Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, ConnectPeers, GetCollections, NewIndex, NewNode, Request,
    SetActiveCollectionVersion, SyncCollectionVersions, SyncDocs, UpdateDoc,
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
/// type-level `@index` and not an index created later.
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

//! WASM-backed function fields in GraphQL queries.

mod cid;
mod input;
mod nac;
mod projection;
mod relation;
mod sandbox;
mod sync;

use integration_test::actions::shared::{IndexField, IndexSpec, Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddLens, AddView,
    ConnectPeers, ExportBackup, GetCollections, ImportBackup, NewEncryptedIndex, NewIndex, NewNode,
    RefreshViews, Request, SetActiveCollectionVersion, SyncCollectionVersions, SyncDocs, TxnBegin,
    TxnCommit, UpdateDoc,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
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
                        // A list that carries `name` and no `displayName`: a
                        // null or an empty list would pass a bare `not
                        // (contains(..))`, so both facts are required.
                        "inputFields": integration_test::m::all(json!([
                            integration_test::m::contains(json!([{ "name": "name" }])),
                            integration_test::m::not(integration_test::m::contains(
                                json!([{ "name": "displayName" }])
                            )),
                        ])),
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
            AddCollection {
                sdl: Text::concat([
                    Text::Plain("type Embedded { name: String vector: [Float32!] @embedding(fields: [\"displayName\"], provider: \"openai\", model: \"m\") displayName: String @function(transform: \"".into()),
                    Text::reference("copy"),
                    Text::Plain("\") }".into()),
                ]),
                expected_error: Some(
                    "embedding fields cannot refer to a function field. Field: displayName"
                        .into(),
                ),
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
            NewEncryptedIndex {
                collection: "Users".into(),
                field_name: "displayName".into(),
                index_type: "equality".into(),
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
                request: "query { Users { name displayName score } }".into(),
                expected_data: json!({ "Users": [{ "name": "Ada", "displayName": "Ada", "score": 7 }] }),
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

/// `type Users @policy(...) { <fields> }` naming the captured policy and
/// resource, with the `copy` lens captured as `lens` spliced in where `fields`
/// says `{lens}`.
fn users_policy(fields: &str, resource: &str) -> Actions {
    let (before, after) = fields.split_once("{lens}").unwrap();
    AddCollection {
        sdl: Text::concat([
            Text::Plain("type Users @policy(id: \"".into()),
            Text::reference("policy"),
            Text::Plain(format!("\", resource: \"{resource}\") {{ {before}")),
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
                query: "Users { displayName }".into(),
                sdl: "type UserView @storage(mode: Materialized) { displayName: String }".into(),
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
            RefreshViews {
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView { displayName } }".into(),
                expected_data: json!({ "UserView": [{ "displayName": "Ada" }] }),
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("ada"),
                doc_map: json!({ "name": "Grace" }),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView { displayName } }".into(),
                expected_data: json!({ "UserView": [{ "displayName": "Grace" }] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// Repointing a relation changes only its stored foreign key. Both a
/// projection and a filter on a computed field must observe the new head.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_materialized_view_tracks_the_foreign_key_read_by_a_function() {
    let author = |name: &'static str| -> Actions {
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({"name": name})),
            common: Common {
                capture: captures([(name, "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "key", "_authorID"),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain("type Author { name: String } type Book { title: String author: Author key: String @function(transform: \"".into()),
                    Text::reference("lens"),
                    Text::Plain("\") }".into()),
                ]),
                ..Default::default()
            }.into(),
            author("ada"),
            author("grace"),
            AddView {
                query: "Book { key }".into(),
                sdl: "type BookView @storage(mode: Materialized) { key: String }".into(),
                ..Default::default()
            }.into(),
            AddView {
                query: Text::concat([
                    Text::Plain("Book(filter: {key: {_eq: \"".into()),
                    Text::reference("ada"),
                    Text::Plain("\"}}) { title }".into()),
                ]),
                sdl: "type AdaBooks @storage(mode: Materialized) { title: String }".into(),
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title":"One","_authorID":m::r("ada")})),
                common: Common {capture: captures([("book","/docID")]), ..Default::default()},
                ..Default::default()
            }.into(),
            RefreshViews::default().into(),
            Request {
                request: "query { BookView { key } AdaBooks { title } }".into(),
                expected_data: json!({"BookView":[{"key":m::r("ada")}],"AdaBooks":[{"title":"One"}]}),
                ..Default::default()
            }.into(),
            UpdateDoc {
                collection: "Book".into(),
                doc_id: Text::reference("book"),
                doc_map: json!({"_authorID":m::r("grace")}),
                ..Default::default()
            }.into(),
            RefreshViews::default().into(),
            Request {
                request: "query { BookView { key } AdaBooks { title } }".into(),
                expected_data: json!({"BookView":[{"key":m::r("grace")}],"AdaBooks":[]}),
                ..Default::default()
            }.into(),
        ])
    }.execute();
}

/// A CID read of a relation computes the function fields the relation select
/// names from the related document at that CID, as a CID read of the document
/// itself does.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_cid_read_of_a_relation_answers_function_fields_of_its_document() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain("type Book { title: String author: Author } type Author { name: String displayName: String @function(transform: \"".into()),
                    Text::reference("lens"),
                    Text::Plain("\") }".into()),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                common: Common {
                    capture: captures([("author", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "One", "_authorID": m::r("author") })),
                common: Common {
                    capture: captures([("book", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from(r#"query { Book(docID: ""#),
                    Text::reference("book"),
                    Text::from(r#"") { _version { cid } } }"#),
                ]),
                common: Common {
                    capture: captures([("cid", "/data/Book/0/_version/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Book".into(),
                doc_id: Text::reference("book"),
                doc_map: json!({ "title": "Two" }),
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Author".into(),
                doc_id: Text::reference("author"),
                doc_map: json!({ "name": "Grace" }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Author { name displayName } }".into(),
                expected_data: json!({
                    "Author": [{ "name": "Grace", "displayName": "Grace" }]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from(r#"query { Book(cid: ""#),
                    Text::reference("cid"),
                    Text::from(r#"", docID: ""#),
                    Text::reference("book"),
                    Text::from(r#"") { title author { name displayName } } }"#),
                ]),
                expected_data: json!({
                    "Book": [{
                        "title": "One",
                        "author": { "name": "Ada", "displayName": "Ada" }
                    }]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A CID read of a relation to a `@policy` collection computes the function
/// fields of the related document once the caller is admitted to it, as a
/// relation to an ungoverned collection does.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_cid_read_of_a_policy_relation_answers_function_fields_of_its_document() {
    let owner = Common {
        identity_seed: Some(1),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            AddDACPolicy {
                policy: "description: test\nname: test\nresources:\n- name: authors\n  permissions:\n  - name: read\n    expr: reader\n  - name: update\n  - name: delete\n  relations:\n  - name: reader\n    types:\n    - actor\n".into(),
                common: Common {
                    capture: captures([("policy", "/policyID")]),
                    ..owner.clone()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain("type Book { title: String author: Author } type Author @policy(id: \"".into()),
                    Text::reference("policy"),
                    Text::Plain("\", resource: \"authors\") { name: String displayName: String @function(transform: \"".into()),
                    Text::reference("lens"),
                    Text::Plain("\") }".into()),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                common: Common {
                    capture: captures([("author", "/docID")]),
                    ..owner.clone()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "One", "_authorID": m::r("author") })),
                common: Common {
                    capture: captures([("book", "/docID")]),
                    ..owner.clone()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from(r#"query { Book(docID: ""#),
                    Text::reference("book"),
                    Text::from(r#"") { _version { cid } } }"#),
                ]),
                common: Common {
                    capture: captures([("cid", "/data/Book/0/_version/0/cid")]),
                    ..owner.clone()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from(r#"query { Book(cid: ""#),
                    Text::reference("cid"),
                    Text::from(r#"", docID: ""#),
                    Text::reference("book"),
                    Text::from(r#"") { title author { name displayName } } }"#),
                ]),
                expected_data: json!({
                    "Book": [{
                        "title": "One",
                        "author": { "name": "Ada", "displayName": "Ada" }
                    }]
                }),
                common: owner,
                ..Default::default()
            }
            .into(),
            // A caller denied the author gets no author, computed or stored.
            Request {
                request: Text::concat([
                    Text::from(r#"query { Book(cid: ""#),
                    Text::reference("cid"),
                    Text::from(r#"", docID: ""#),
                    Text::reference("book"),
                    Text::from(r#"") { title author { name displayName } } }"#),
                ]),
                expected_data: json!({
                    "Book": [{
                        "title": "One",
                        "author": null
                    }]
                }),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A create's and an upsert's response compute function fields from the
/// document written, as an update's does.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn create_and_upsert_responses_answer_function_fields_of_their_document() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            users(r#"name: String displayName: String @function(transform: "{lens}")"#),
            Request {
                request:
                    r#"mutation { add_Users(input: {name: "Ada"}) { name displayName } }"#.into(),
                expected_data: json!({ "add_Users": [{ "name": "Ada", "displayName": "Ada" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { create_Users(input: {name: "Grace"}) { name displayName } }"#
                    .into(),
                expected_data: json!({
                    "create_Users": [{ "name": "Grace", "displayName": "Grace" }]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { upsert_Users(filter: {name: {_eq: "Hopper"}}, add: {name: "Hopper"}, update: {name: "Hopper"}) { name displayName } }"#
                    .into(),
                expected_data: json!({
                    "upsert_Users": [{ "name": "Hopper", "displayName": "Hopper" }]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { upsert_Users(filter: {name: {_eq: "Ada"}}, add: {name: "Ada"}, update: {name: "Ada"}) { name displayName } }"#
                    .into(),
                expected_data: json!({ "upsert_Users": [{ "name": "Ada", "displayName": "Ada" }] }),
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

/// A function field is computed for a document the caller may read, and a
/// document a policy hides is not returned to that caller.
#[test]
#[mantra_macros::req_test("defra.query.function.referenced")]
fn a_function_field_is_computed_only_for_documents_the_caller_may_read() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#
                .into(),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain("type Users @policy(id: \"".into()),
                    Text::reference("policy"),
                    Text::Plain(
                        "\", resource: \"users\") { name: String displayName: String @function(transform: \""
                            .into(),
                    ),
                    Text::reference("lens"),
                    Text::Plain("\") }".into()),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                common: Common {
                    identity_seed: Some(1),
                    retry: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { Users { name displayName } }"#.into(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { Users { name displayName } }"#.into(),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                expected_data: json!({ "Users": [{ "name": "Ada", "displayName": "Ada" }] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// On a `@policy` collection every read path computes a selected function
/// field above the permission filter: a filter that keeps the row for an
/// index scan, an ordering that keeps it for an index, a condition mixing
/// stored and computed branches under `_or`, and a `docID` lookup.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_policy_collection_computes_on_every_read_path() {
    let identity = |seed: u64| Common {
        identity_seed: Some(seed),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "age", "dst": "score" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - name: reader
    types:
    - actor
"#
                .into(),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            users_policy(
                r#"name: String @index age: Int score: Int @function(transform: "{lens}")"#,
                "users",
            ),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada", "age": 41 })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("ada", "/docID")]),
                    retry: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Grace", "age": 7 })),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACActorRelationship {
                collection: "Users".into(),
                doc_id: Text::reference("ada"),
                relation: "reader".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: identity(1),
                ..Default::default()
            }
            .into(),
            // A condition on a computed field keeps the row through an index
            // scan, and the ordering comes from the index the filter keeps.
            Request {
                request:
                    r#"query { Users(filter: {score: {_gt: 5}}, order: {name: ASC}) { name score } }"#
                        .into(),
                common: identity(2),
                expected_data: json!({ "Users": [{ "name": "Ada", "score": 41 }] }),
                ..Default::default()
            }
            .into(),
            // An ordering alone still computes the selected field.
            Request {
                request: r#"query { Users(order: {name: ASC}) { name score } }"#.into(),
                common: identity(2),
                expected_data: json!({ "Users": [{ "name": "Ada", "score": 41 }] }),
                ..Default::default()
            }
            .into(),
            // A stored branch that matches holds the row even though the
            // computed branch fails: the disjunction is decided whole.
            Request {
                request:
                    r#"query { Users(filter: {_or: [{name: {_eq: "Ada"}}, {score: {_gt: 100}}]}) { name score } }"#
                        .into(),
                common: identity(2),
                expected_data: json!({ "Users": [{ "name": "Ada", "score": 41 }] }),
                ..Default::default()
            }
            .into(),
            // A `docID` lookup materializes its row before the plan, and the
            // field is computed for it once the caller is admitted.
            Request {
                request: Text::concat([
                    Text::from(r#"query { Users(docID: ""#),
                    Text::reference("ada"),
                    Text::from(r#"") { name score } }"#),
                ]),
                common: identity(2),
                expected_data: json!({ "Users": [{ "name": "Ada", "score": 41 }] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A top-level aggregate over a `@policy` collection's function field computes
/// the field for each document the caller may read: the owner aggregates both
/// documents, a reader of Ada aggregates hers alone, and an identity with no
/// relation aggregates nothing.
#[test]
#[mantra_macros::req_test("defra.query.function.policy-aggregate")]
fn a_policy_aggregate_computes_the_documents_the_caller_may_read() {
    let identity = |seed: u64| Common {
        identity_seed: Some(seed),
        ..Default::default()
    };
    let mut actions = vec![
        copy_lens("lens", "score", "age"),
        AddDACPolicy {
            policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - name: reader
    types:
    - actor
"#
            .into(),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        users_policy(
            r#"name: String age: Int score: Int @function(transform: "{lens}")"#,
            "users",
        ),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Ada", "age": 41 })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("ada", "/docID")]),
                retry: true,
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Grace", "age": 7 })),
            common: identity(1),
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("ada"),
            relation: "reader".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: identity(1),
            ..Default::default()
        }
        .into(),
    ];
    // (identity, SUM, AVG, MIN, MAX, COUNT of score > 5)
    let expectations = [
        (1, json!(48), json!(24), json!(7), json!(41), json!(2)),
        (2, json!(41), json!(41), json!(41), json!(41), json!(1)),
        (3, json!(0), json!(0), json!(null), json!(null), json!(0)),
    ];
    for (seed, sum, avg, min, max, count) in expectations {
        for (request, expected) in [
            (
                "query { SUM(Users: {field: score}) }",
                json!({ "SUM": sum }),
            ),
            (
                "query { AVG(Users: {field: score}) }",
                json!({ "AVG": avg }),
            ),
            (
                "query { MIN(Users: {field: score}) }",
                json!({ "MIN": min }),
            ),
            (
                "query { MAX(Users: {field: score}) }",
                json!({ "MAX": max }),
            ),
            (
                "query { COUNT(Users: {filter: {score: {_gt: 5}}}) }",
                json!({ "COUNT": count }),
            ),
        ] {
            actions.push(
                Request {
                    request: request.into(),
                    common: identity(seed),
                    expected_data: expected,
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A policy collection's filtered update and delete choose the same targets
/// when the write is prepared as when it runs: the preparation rechecks only
/// the stored conditions, exactly as execution does, so a filter on a
/// function field does not change the target set between the two passes.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_policy_function_filter_prepares_and_runs_the_same_targets() {
    let reader = Common {
        identity_seed: Some(2),
        ..Default::default()
    };
    let owner = Common {
        identity_seed: Some(1),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "age", "dst": "score" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
    expr: reader
  - name: read
    expr: reader
  - name: update
    expr: reader
  relations:
  - name: reader
    types:
    - actor
"#
                .into(),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            users_policy(
                r#"name: String age: Int score: Int @function(transform: "{lens}")"#,
                "users",
            ),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada", "age": 41 })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("ada", "/docID")]),
                    retry: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // Bob holds no `age`, so his field would fail to compute: he is
            // never transformed, and the filter must not take him.
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Bob" })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("bob", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACActorRelationship {
                collection: "Users".into(),
                doc_id: Text::reference("ada"),
                relation: "reader".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: owner.clone(),
                ..Default::default()
            }
            .into(),
            // Grace is readable too, but matches neither mutation's predicate
            // (score 40 neither 41 nor 42): a write must leave her alone.
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Grace", "age": 40 })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("grace", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACActorRelationship {
                collection: "Users".into(),
                doc_id: Text::reference("grace"),
                relation: "reader".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: owner.clone(),
                ..Default::default()
            }
            .into(),
            // A filter on the computed field picks the one readable document,
            // and the update lands on it: it used to fail with "mutation
            // target changed after key preparation", the preparation pass
            // having rechecked the whole filter against stored documents.
            Request {
                request:
                    r#"mutation { update_Users(filter: {score: {_eq: 41}}, input: {age: 42}) { name score } }"#
                        .into(),
                common: reader.clone(),
                expected_data: json!({ "update_Users": [{ "name": "Ada", "score": 42 }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { Users(order: {name: ASC}) { name age } }"#.into(),
                common: owner.clone(),
                expected_data: json!({
                    "Users": [
                        { "name": "Ada", "age": 42 },
                        { "name": "Bob", "age": null },
                        { "name": "Grace", "age": 40 }
                    ]
                }),
                ..Default::default()
            }
            .into(),
            // The same for a delete filtered on the computed field.
            Request {
                request: r#"mutation { delete_Users(filter: {score: {_eq: 42}}) { name age } }"#
                    .into(),
                common: reader.clone(),
                expected_data: json!({ "delete_Users": [{ "name": "Ada", "age": 42 }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { Users(order: {name: ASC}) { name age } }"#.into(),
                common: owner,
                expected_data: json!({
                    "Users": [
                        { "name": "Bob", "age": null },
                        { "name": "Grace", "age": 40 }
                    ]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// Adding a collection whose function field names an unregistered transform
/// fails inside an explicit transaction too, before it can commit, and a lens
/// staged in the same transaction keeps the add valid.
#[test]
#[mantra_macros::req_test("defra.query.function.write")]
fn an_explicit_transaction_add_checks_the_function_transform() {
    const MISSING: &str = "bafyreiabmrtgxy5dgotuc53gfaamuqhlzugyeetzbuv7s3x6ufmlr5ylga";
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            TxnBegin::default().into(),
            AddCollection {
                txn: Some(0),
                sdl: Text::Plain(format!(
                    r#"type Unstaged {{ name: String displayName: String @function(transform: "{MISSING}") }}"#
                )),
                expected_error: Some(format!("lens CID not found: {MISSING}")),
                ..Default::default()
            }
            .into(),
            // A lens staged in this transaction, then a collection naming it:
            // the check reads the transaction's own lens store.
            AddLens {
                txn: Some(0),
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "displayName", "src": "name" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("staged", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                txn: Some(0),
                sdl: Text::concat([
                    Text::Plain("type Staged { name: String displayName: String @function(transform: \"".into()),
                    Text::reference("staged"),
                    Text::Plain("\") }".into()),
                ]),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            // The staged collection answers its computed field after commit.
            AddDoc {
                collection: "Staged".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Staged { name displayName } }".into(),
                expected_data: json!({ "Staged": [{ "name": "Ada", "displayName": "Ada" }] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A mutation on a `@policy` collection answers the function fields its
/// response selects, for a hidden document it never transforms.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_policy_mutation_computes_its_filter_and_response() {
    let reader = Common {
        identity_seed: Some(2),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "age", "dst": "score" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
    expr: reader
  - name: read
    expr: reader
  - name: update
    expr: reader
  relations:
  - name: reader
    types:
    - actor
"#
                .into(),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            users_policy(
                r#"name: String age: Int score: Int @function(transform: "{lens}")"#,
                "users",
            ),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada", "age": 41 })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("ada", "/docID")]),
                    retry: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // Bob holds no `age`, so computing his field fails: the reader is
            // not allowed him, and the mutation below neither fails on him nor
            // takes him.
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Bob" })),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACActorRelationship {
                collection: "Users".into(),
                doc_id: Text::reference("ada"),
                relation: "reader".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // The response answers the computed field of the document the
            // caller was allowed to update.
            Request {
                request: Text::concat([
                    Text::from(r#"mutation { update_Users(docID: [""#),
                    Text::reference("ada"),
                    Text::from(r#""], input: {age: 42}) { name score } }"#),
                ]),
                common: reader.clone(),
                expected_data: json!({ "update_Users": [{ "name": "Ada", "score": 42 }] }),
                ..Default::default()
            }
            .into(),
            // A delete's response answers the computed field of the document
            // it was allowed to delete.
            Request {
                request: Text::concat([
                    Text::from(r#"mutation { delete_Users(docID: [""#),
                    Text::reference("ada"),
                    Text::from(r#""]) { name score } }"#),
                ]),
                common: reader.clone(),
                expected_data: json!({ "delete_Users": [{ "name": "Ada", "score": 42 }] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A `_join` whose `on` names a function field computes it for the parent and
/// for every target document, so the join matches on the computed value.
#[test]
#[mantra_macros::req_test("defra.query.function.referenced")]
fn a_join_on_a_function_field_matches_the_computed_value() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain(
                        "type Book { title: String authorName: String } type Users { name: String displayName: String @function(transform: \"".into(),
                    ),
                    Text::reference("lens"),
                    Text::Plain("\") }".into()),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "One", "authorName": "Ada" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query { Book { title author: _join(collection: "Users", on: {authorName: "displayName"}) { name } } }"#.into(),
                expected_data: json!({
                    "Book": [{ "title": "One", "author": [{ "name": "Ada" }] }]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A later mutation in the same request filters on a function field computed
/// from the document an earlier mutation staged.
#[test]
#[mantra_macros::req_test("defra.query.function.referenced")]
fn a_later_mutation_filters_on_a_staged_function_field() {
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
                request: Text::concat([
                    Text::from(r#"mutation { first: update_Users(docID: [""#),
                    Text::reference("ada"),
                    Text::from(
                        r#""], input: {name: "Grace"}) { name } second: update_Users(filter: {displayName: {_eq: "Grace"}}, input: {age: 2}) { name age displayName } excluded: update_Users(filter: {displayName: {_eq: "Ada"}}, input: {age: 9}) { name age } }"#,
                    ),
                ]),
                expected_data: json!({
                    "first": [{ "name": "Grace" }],
                    "second": [{ "name": "Grace", "age": 2, "displayName": "Grace" }],
                    "excluded": []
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
            request: Text::concat([
                Text::from(r#"query { Users(cid: ""#),
                Text::reference("first"),
                Text::from(r#"", docID: ""#),
                Text::reference("ada"),
                Text::from(r#"") { points: score } }"#),
            ]),
            expected_error: Some(misfit.into()),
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
        Request {
            request: "query @explain(type: execute) { Users(filter: {score: {_eq: 1}}) { name } }"
                .into(),
            expected_data: json!({
                "explain": m::object(json!({
                    "executionSuccess": false,
                    "executionErrors": [misfit],
                    "operationNode": []
                }))
            }),
            ..Default::default()
        }
        .into(),
    ];
    for request in [
        "query { Users { points: score } }",
        "query { Users(filter: {score: {_eq: 1}}) { name } }",
        "query { Users(order: {score: ASC}) { name } }",
        "query { Users(groupBy: [score]) { GROUP { name } } }",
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
                sdl: "type UserView @storage(mode: OnDemand) { name: String displayName: String }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name displayName }".into(),
                sdl: "type CachedView @storage(mode: Materialized) { name: String displayName: String }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: r#"Users(filter: {name: {_eq: "score"}}) { name displayName }"#.into(),
                sdl:
                    "type LiteralView @storage(mode: OnDemand) { name: String displayName: String }"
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
            users_request(
                "query { LiteralView { name displayName } }",
                None,
                json!({ "LiteralView": [] }),
            ),
        ])
    }
    .execute();
}

/// On a `@policy` collection the function fields of a readable document are
/// computed for that document alone: the transform of a document the caller
/// may not read never runs, so it cannot fail the request nor decide a
/// condition on its field.
#[test]
#[mantra_macros::req_test(
    "defra.query.function.compute",
    "defra.query.function.policy-aggregate"
)]
fn a_hidden_document_is_never_transformed() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "age", "dst": "score" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - name: reader
    types:
    - actor
"#
                .into(),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            users_policy(
                r#"name: String age: Int score: Int @function(transform: "{lens}")"#,
                "users",
            ),
            // The transform reads `age`, which `Bob` does not have: computing
            // his field fails, so a request that transforms him fails.
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada", "age": 41 })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("ada", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Bob" })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("bob", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // Bob's head CID, read by the owner who created him.
            Request {
                request: Text::concat([
                    Text::from(r#"query { Users(docID: ""#),
                    Text::reference("bob"),
                    Text::from(r#"") { _version { cid } } }"#),
                ]),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("bob_cid", "/data/Users/0/_version/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACActorRelationship {
                collection: "Users".into(),
                doc_id: Text::reference("ada"),
                relation: "reader".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // The reader is allowed Ada alone, so her field is the only one
            // computed: the request succeeds where transforming Bob's would
            // fail it.
            Request {
                request: r#"query { Users { name } }"#.into(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                expected_data: json!({ "Users": [{ "name": "Ada" }] }),
                ..Default::default()
            }
            .into(),
            // A condition on the field decides on the readable documents only.
            Request {
                request: r#"query { Users(filter: {score: {_eq: 41}}) { name score } }"#.into(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                expected_data: json!({ "Users": [{ "name": "Ada", "score": 41 }] }),
                ..Default::default()
            }
            .into(),
            // A top-level aggregate computes the field for the readable
            // documents alone: transforming Bob would fail it.
            Request {
                request: r#"query { SUM(Users: {field: score}) }"#.into(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                expected_data: json!({ "SUM": 41 }),
                ..Default::default()
            }
            .into(),
            // A CID read of the document the reader may not read reconstructs
            // it, and reading it is denied: the transform of it never runs, so
            // the request answers nothing rather than failing.
            Request {
                request: Text::concat([
                    Text::from(r#"query { Users(cid: ""#),
                    Text::reference("bob_cid"),
                    Text::from(r#"") { name score } }"#),
                ]),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
            // Its commits answer no delta, and the request is not failed by a
            // transform of the document the reader may not read.
            Request {
                request: Text::concat([
                    Text::from(r#"query { _commits(docID: ""#),
                    Text::reference("bob"),
                    Text::from(r#"") { cid } }"#),
                ]),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                expected_data: json!({ "_commits": [] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A non-null function field whose transform omits it answers a type error,
/// where a nillable one answers null.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_non_null_function_field_rejects_a_missing_output() {
    let error = "function field score returned null, which does not fit its declared type Int!";
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            // The transform writes `dst`, so every other field it is asked for
            // is absent from its output.
            copy_lens("lens", "displayName", "name"),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain(
                        "type Users { name: String displayName: String @function(transform: \""
                            .into(),
                    ),
                    Text::reference("lens"),
                    Text::Plain("\") omitted: Int @function(transform: \"".into()),
                    Text::reference("lens"),
                    Text::Plain("\") score: Int! @function(transform: \"".into()),
                    Text::reference("lens"),
                    Text::Plain("\") }".into()),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                ..Default::default()
            }
            .into(),
            // The nillable field answers null when the transform omits it.
            Request {
                request: "query { Users { name displayName omitted } }".into(),
                expected_data: json!({ "Users": [{ "name": "Ada", "displayName": "Ada", "omitted": null }] }),
                ..Default::default()
            }
            .into(),
            // The non-null one fails the request instead of answering null.
            Request {
                request: "query { Users { name score } }".into(),
                expected_error: Some(error.into()),
                expected_data: json!(null),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A relation child collection computes its own function fields inside its
/// permission filter: a readable child answers the computed value, a hidden
/// one is not transformed, and a condition on the field keeps the readable
/// children that match.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_relation_child_computes_its_function_fields() {
    let owner = Common {
        identity_seed: Some(1),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "dst": "score", "src": "title" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: books
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
  - name: create
  relations:
  - name: reader
    types:
    - actor
"#
                .into(),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::Plain("type Author { name: String books: [Book] } type Book @policy(id: \"".into()),
                    Text::reference("policy"),
                    Text::Plain("\", resource: \"books\") { title: String score: String @function(transform: \"".into()),
                    Text::reference("lens"),
                    Text::Plain("\") author: Author }".into()),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                common: Common {
                    capture: captures([("ada", "/docID")]),
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "One", "_authorID": Text::reference("ada") })),
                common: Common {
                    capture: captures([("one", "/docID")]),
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "Two", "_authorID": Text::reference("ada") })),
                common: Common {
                    capture: captures([("two", "/docID")]),
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // The owner reads both, and each answers the computed value.
            Request {
                request: r#"query { Author { name books(order: {title: ASC}) { title score } } }"#
                    .into(),
                common: owner.clone(),
                expected_data: json!({
                    "Author": [{
                        "name": "Ada",
                        "books": [
                            { "title": "One", "score": "One" },
                            { "title": "Two", "score": "Two" }
                        ]
                    }]
                }),
                ..Default::default()
            }
            .into(),
            // A condition on the child's computed field decides on the
            // computed value, not on a null the scan read before computing.
            Request {
                request: r#"query { Author { name books(filter: {score: {_eq: "Two"}}) { title score } } }"#
                    .into(),
                common: owner.clone(),
                expected_data: json!({
                    "Author": [{ "name": "Ada", "books": [{ "title": "Two", "score": "Two" }] }]
                }),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("ada") })),
                common: owner.clone(),
                ..Default::default()
            }
            .into(),
            AddDACActorRelationship {
                collection: "Book".into(),
                doc_id: Text::reference("one"),
                relation: "reader".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: owner.clone(),
                ..Default::default()
            }
            .into(),
            // A reader may see one book and no other: the hidden book is not
            // returned, so a test that returned both would fail here, and its
            // transform never runs.
            Request {
                request: r#"query { Author { name books { title score } } }"#.into(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                expected_data: json!({
                    "Author": [{ "name": "Ada", "books": [{ "title": "One", "score": "One" }] }]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A collection with no policy decides a function-field filter on the read it
/// resolves, so Delete and Upsert find the same document preparation did.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_non_policy_mutation_filter_computes_before_it_deletes() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            users(r#"name: String displayName: String @function(transform: "{lens}")"#),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Grace" })),
                ..Default::default()
            }
            .into(),
            // The delete resolves its filter through the same read it
            // decides on, so the computed name picks Grace and only her.
            Request {
                request: r#"mutation { delete_Users(filter: {displayName: {_eq: "Grace"}}) { name displayName } }"#
                    .into(),
                expected_data: json!({
                    "delete_Users": [{ "name": "Grace", "displayName": "Grace" }]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({ "Users": [{ "name": "Ada" }] }),
                ..Default::default()
            }
            .into(),
            // An upsert's filter decides on the computed value too: it updates
            // Ada and adds nobody.
            Request {
                request: r#"mutation { upsert_Users(filter: {displayName: {_eq: "Ada"}}, update: {name: "Hopper"}, add: {name: "New"}) { name displayName } }"#
                    .into(),
                expected_data: json!({
                    "upsert_Users": [{ "name": "Hopper", "displayName": "Hopper" }]
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name displayName } }".into(),
                expected_data: json!({ "Users": [{ "name": "Hopper", "displayName": "Hopper" }] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// A write that names its document by ID and supplies a filter evaluates the
/// whole predicate on the authorized document, so a function-field condition
/// the selection never decided still refuses the write.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_doc_id_update_checks_its_function_field_predicate() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            users(r#"name: String age: Int displayName: String @function(transform: "{lens}")"#),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Bob", "age": 1 })),
                common: Common {
                    capture: captures([("bob", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // `displayName` is "Bob", so the predicate is false: the write
            // changes nothing and answers no document.
            Request {
                request: Text::concat([
                    Text::from(r#"mutation { update_Users(docID: [""#),
                    Text::reference("bob"),
                    Text::from(
                        r#""], filter: {displayName: {_eq: "Alice"}}, input: {age: 2}) { name age } }"#,
                    ),
                ]),
                expected_data: json!({ "update_Users": [] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name age } }".into(),
                expected_data: json!({ "Users": [{ "name": "Bob", "age": 1 }] }),
                ..Default::default()
            }
            .into(),
            // The predicate that holds lets it through.
            Request {
                request: Text::concat([
                    Text::from(r#"mutation { update_Users(docID: [""#),
                    Text::reference("bob"),
                    Text::from(
                        r#""], filter: {displayName: {_eq: "Bob"}}, input: {age: 2}) { name age } }"#,
                    ),
                ]),
                expected_data: json!({ "update_Users": [{ "name": "Bob", "age": 2 }] }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

/// An `_alias` condition on a function field waits for the computation, so a
/// document whose computed value matches is kept, not dropped on a null.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn an_alias_condition_on_a_function_field_decides_after_computing() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "displayName", "name"),
            users(r#"name: String displayName: String @function(transform: "{lens}")"#),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Grace" })),
                ..Default::default()
            }
            .into(),
            // The scan cannot decide this: `s` is the computed field's value,
            // which is absent from the stored document, so a scan that
            // decides the condition itself keeps nothing.
            Request {
                request:
                    r#"query { Users(filter: {_alias: {s: {_eq: "Grace"}}}) { name s: displayName } }"#
                        .into(),
                expected_data: json!({ "Users": [{ "name": "Grace", "s": "Grace" }] }),
                ..Default::default()
            }
            .into(),

        ])
    }
    .execute();
}

/// A `docID` update on a policy-gated collection whose filter reads a function
/// field decides that predicate on the computed value during preparation, so
/// the target it updates is the one execution updates.
#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_policy_doc_id_update_decides_its_function_filter_in_preparation() {
    let owner = Common {
        identity_seed: Some(1),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            copy_lens("lens", "score", "name"),
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
    expr: reader
  - name: read
    expr: reader
  - name: update
    expr: reader
  relations:
  - name: reader
    types:
    - actor
"#
                .into(),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            users_policy(
                r#"name: String age: Int score: String @function(transform: "{lens}")"#,
                "users",
            ),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada", "age": 1 })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("ada", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            // No relation is added: the owner reads and updates her document
            // through the policy's ownership rule, and the prep read and the
            // execution read decide the same predicate on the same value.
            Request {
                request: Text::concat([
                    Text::from(r#"mutation { update_Users(docID: [""#),
                    Text::reference("ada"),
                    Text::from(
                        r#""], filter: {score: {_eq: "Grace"}}, input: {age: 9}) { name age score } }"#,
                    ),
                ]),
                common: owner.clone(),
                expected_data: json!({ "update_Users": [] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name age } }".into(),
                common: owner.clone(),
                expected_data: json!({ "Users": [{ "name": "Ada", "age": 1 }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from(r#"mutation { update_Users(docID: [""#),
                    Text::reference("ada"),
                    Text::from(
                        r#""], filter: {score: {_eq: "Ada"}}, input: {age: 2}) { name age score } }"#,
                    ),
                ]),
                common: owner,
                expected_data: json!({
                    "update_Users": [{ "name": "Ada", "age": 2, "score": "Ada" }]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_restored_function_field_runs_on_an_empty_node() {
    let on = |node: &str| Common {
        node: Some(node.into()),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        actions: vec![
            NewNode {
                development: Some(true),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                development: Some(true),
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
            AddCollection {
                sdl: Text::concat([
                    Text::Plain(
                        "type Users { name: String displayName: String @function(transform: \""
                            .into(),
                    ),
                    Text::reference("copy"),
                    Text::Plain("\") }".into()),
                ]),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "Ada"})),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ExportBackup {
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ImportBackup {
                common: on("db1"),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { displayName } }".into(),
                expected_data: json!({"Users": [{"displayName": "Ada"}]}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

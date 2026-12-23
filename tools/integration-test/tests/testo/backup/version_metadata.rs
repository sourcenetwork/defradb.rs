//! A restored version keeps the metadata that no definition block carries, and
//! a view query's lens transform is registered before the view is served.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddLens, AddView, ExportBackup, GetCollections, ImportBackup,
    NewNode, Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn same_collection(source: &str, target: &str, collection: &str, name: &str) -> [Actions; 2] {
    [
        GetCollections {
            collection_name: Some(collection.into()),
            common: Common {
                capture: captures([(name, "/collections")]),
                ..on(source)
            },
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some(collection.into()),
            expected_data: json!({ "collections": m::r(name) }),
            common: on(target),
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.version")]
fn version_metadata_and_view_transform_survive_export_import() {
    let mut actions: Vec<Actions> = vec![
        node("db0"),
        AddCollection {
            sdl: r#"
                type User {
                    name: String @default(value: "Anonymous")
                    tags: [String!] @constraints(size: 2)
                }

                type EmbeddedNote {
                    name: String
                    name_v: [Float32!] @embedding(
                        fields: ["name"],
                        provider: "ollama",
                        model: "nomic-embed-text",
                        url: "http://localhost:11434/api"
                    )
                }

                type Note {
                    name: String
                }

                interface Node {
                    name: String
                }
            "#
            .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "name": "John" })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddLens {
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "dst": "fullName", "src": "name" }),
                    path: "bin/lenses/copy.wasm".into(),
                }]),
            },
            common: Common {
                capture: captures([("lens0", "/lensID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        AddView {
            query: r#"
                Note {
                    name
                }
            "#
            .into(),
            sdl: r#"
                type NoteView @materialized(if: false) {
                    fullName: String
                }
            "#
            .into(),
            transform_cid: Some(Text::reference("lens0")),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddView {
            query: r#"
                Note {
                    name
                }
            "#
            .into(),
            sdl: r#"
                type CachedNote @materialized(if: true) {
                    name: String
                }
            "#
            .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { CachedNote { name } }".into(),
            expected_data: json!({ "CachedNote": [{ "name": "John" }] }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { NoteView { fullName } }".into(),
            expected_data: json!({ "NoteView": [{ "fullName": "John" }] }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: String::new(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        node("db1"),
        ImportBackup {
            file: String::new(),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ];
    for (collection, capture) in [
        ("User", "user_meta"),
        ("EmbeddedNote", "embedding_meta"),
        ("Note", "note_meta"),
        ("NoteView", "view_meta"),
        ("CachedNote", "cached_meta"),
        ("Node", "node_meta"),
    ] {
        actions.extend(same_collection("db0", "db1", collection, capture));
    }
    actions.extend([
        Actions::from(Request {
            request: "query { CachedNote { name } }".into(),
            expected_data: json!({ "CachedNote": [{ "name": "John" }] }),
            common: on("db1"),
            ..Default::default()
        }),
        Request {
            request: "query { Node { name } }".into(),
            expected_error: Some(r#"Cannot query field "Node" on type "Query"."#.into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"tags": ["a", "b", "c"]})),
            expected_error: Some("array size mismatch".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"tags": ["a", "b"]})),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User { name } }".into(),
            expected_data: json!({"User": [{"name": "Anonymous"}]}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { NoteView { fullName } }".into(),
            expected_data: json!({ "NoteView": [{ "fullName": "John" }] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(RUST),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

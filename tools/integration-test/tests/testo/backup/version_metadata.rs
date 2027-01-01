//! A restored version keeps the metadata that no definition block carries, and
//! a view query's lens transform is registered before the view is served.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddLens, AddView, DamageBackup, ExportBackup, GetCollections,
    ImportBackup, NewNode, PatchCollection, Request, SetActiveCollectionVersion,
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
                type NoteView @storage(mode: OnDemand) {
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
                type CachedNote @storage(mode: Materialized) {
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

#[test]
#[mantra_macros::req_test("defra.backup.car.import.version")]
fn later_omissions_clear_only_import_owned_defaults() {
    let mut actions = vec![node("db0"), node("db1"), node("db2"), node("db3")];
    for (source, default) in [("db0", "imported"), ("db1", ""), ("db2", "operator")] {
        let setting = if default.is_empty() {
            String::new()
        } else {
            format!(r#"@default(value: "{default}")"#)
        };
        actions.push(
            AddCollection {
                sdl: format!("type Item {{ id: Int name: String {setting} }}").into(),
                common: on(source),
                ..Default::default()
            }
            .into(),
        );
    }
    for source in ["db0", "db1"] {
        let file = format!("{source}.car");
        actions.push(
            ExportBackup {
                file: file.clone(),
                common: on(source),
                ..Default::default()
            }
            .into(),
        );
        for target in ["db2", "db3"] {
            actions.push(
                ImportBackup {
                    file: file.clone(),
                    expected_data: json!({}),
                    common: on(target),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    for (target, name) in [("db2", Some("operator")), ("db3", None)] {
        actions.push(
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({"id":1})),
                common: on(target),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            Request {
                request: "query { Item { name } }".into(),
                expected_data: json!({"Item":[{"name":name}]}),
                common: on(target),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        client_types: Some(RUST),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn export(node: &str, file: &str) -> Actions {
    ExportBackup {
        file: file.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn import(node: &str, file: &str) -> Actions {
    ImportBackup {
        file: file.into(),
        expected_data: json!({}),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn run(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(RUST),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.resume")]
fn a_refused_metadata_record_can_be_corrected_and_retried() {
    run(vec![
        node("db0"),
        node("db1"),
        AddCollection {
            sdl: r#"type Item { id: Int name: String @default(value: "restored") }"#.into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        export("db0", "original"),
        DamageBackup {
            file: "original".into(),
            into: "duplicate".into(),
            duplicate_metadata: true,
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "duplicate".into(),
            expected_error: Some("duplicate metadata for field name".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        import("db1", "original"),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({"id":1})),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Item { name } }".into(),
            expected_data: json!({"Item":[{"name":"restored"}]}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.version")]
fn an_inactive_operator_version_keeps_its_default() {
    let mut actions = vec![node("db0"), node("db1")];
    for (source, default) in [("db0", "backup"), ("db1", "operator")] {
        actions.push(
            AddCollection {
                sdl: format!(
                    r#"type Item {{ id: Int name: String @default(value: "{default}") }}"#
                )
                .into(),
                common: on(source),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        export("db0", "original"),
        GetCollections {
            collection_name: Some("Item".into()),
            common: Common {
                capture: captures([("v1", "/collections/0/VersionID")]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch:
                r#"[{"op":"add","path":"/Item/Fields/-","value":{"Name":"note","Kind":"String"}}]"#
                    .into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        import("db1", "original"),
        SetActiveCollectionVersion {
            version_id: Text::reference("v1"),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({"id":1})),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Item { name } }".into(),
            expected_data: json!({"Item":[{"name":"operator"}]}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.version")]
fn a_later_record_dematerializes_an_imported_view_and_clears_embeddings() {
    let mut actions = vec![node("db0"), node("db1"), node("db2")];
    for source in ["db0", "db2"] {
        let embedding = if source == "db0" {
            r#"@embedding(fields: ["name"], provider: "ollama", model: "nomic-embed-text", url: "http://localhost:11434/api")"#
        } else {
            ""
        };
        actions.extend([
            AddCollection {
                sdl: format!(r#"type Note {{ name: String }} type EmbeddedNote {{ name: String name_v: [Float32!] {embedding} }}"#).into(),
                common: on(source), ..Default::default()
            }.into(),
            AddView {
                query: "Note { name }".into(),
                sdl: format!("type CachedNote @storage(mode: {}) {{ name: String }}", if source == "db0" { "Materialized" } else { "OnDemand" }).into(),
                common: on(source), ..Default::default()
            }.into(),
        ]);
    }
    actions.extend([
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({"name":"first"})),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        export("db0", "original"),
        import("db1", "original"),
        export("db0", "later"),
        DamageBackup {
            file: "later".into(),
            into: "clear".into(),
            clear_embeddings: true,
            dematerialize: true,
            ..Default::default()
        }
        .into(),
        import("db1", "clear"),
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({"name":"second"})),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { CachedNote(order: {name: ASC}) { name } }".into(),
            expected_data: json!({"CachedNote":[{"name":"first"},{"name":"second"}]}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(same_collection("db2", "db1", "EmbeddedNote", "cleared"));
    actions.extend(same_collection(
        "db2",
        "db1",
        "CachedNote",
        "dematerialized",
    ));
    run(actions);
}

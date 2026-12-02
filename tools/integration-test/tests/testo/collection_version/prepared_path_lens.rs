use base64::{engine::general_purpose::STANDARD, Engine};
use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, AddView, ConfigureMigration, LensFile, ListLenses, NewNode,
    PatchCollection, Request, Restart, TxnBegin, TxnCommit,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use std::path::{Path, PathBuf};

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn module_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../lenses/target/wasm32-unknown-unknown/debug/rust_wasm32_copy.wasm")
}

fn copy_module(path: &Path) -> LensFile {
    LensFile {
        path: path.to_string_lossy().into(),
        copy_from: Some(module_fixture().to_string_lossy().into()),
        ..Default::default()
    }
}

fn scenario(legacy: bool, missing_blocks: bool, transactional: bool, id: &'static str) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("copy.wasm");
    let mut case = TestCase {
        id,
        client_types: Some(if legacy {
            &[ClientType::InProcess]
        } else {
            RUST_CLIENTS
        }),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddLens {
                txn: transactional.then_some(0),
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        path: format!("file://{}", path.display()),
                        arguments: json!({"src": "name", "dst": "fullName"}),
                    }]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(b"not a WASM module".to_vec()),
                legacy_lens: legacy.then(|| Text::reference("lens")),
                remove_root: missing_blocks,
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name }".into(),
                sdl: "type Names @materialized(if: false) { fullName: String }".into(),
                transform_cid: Some(Text::reference("lens")),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "Ada"})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Names { fullName } }".into(),
                expected_data: json!({"Names": [{"fullName": "Ada"}]}),
                ..Default::default()
            }
            .into(),
            Restart::default().into(),
            Request {
                request: "{ Names { fullName } }".into(),
                expected_data: json!({"Names": [{"fullName": "Ada"}]}),
                ..Default::default()
            }
            .into(),
            LensFile {
                path: path.to_string_lossy().into(),
                ..Default::default()
            }
            .into(),
            Restart::default().into(),
            Request {
                request: "{ Names { fullName } }".into(),
                expected_data: json!({"Names": [{"fullName": "Ada"}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    };
    if missing_blocks {
        case.actions.truncate(3);
        case.actions.push(
            Restart {
                expected_error: Some("cannot recover path-only lens".into()),
                ..Default::default()
            }
            .into(),
        );
    }
    if transactional {
        case.actions.insert(1, TxnBegin::default().into());
        case.actions.insert(
            4,
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
        );
    }
    if !legacy {
        case.actions.insert(
            if transactional { 5 } else { 2 },
            ListLenses {
                include_module_source: true,
                expected_data: json!({"lenses": [{
                    "lensID": m::r("lens"),
                    "modules": [{
                        "Inverse": false,
                        "Arguments": {"src": "name", "dst": "fullName"},
                        "Module": STANDARD.encode(std::fs::read(module_fixture()).unwrap()),
                    }],
                }]}),
                ..Default::default()
            }
            .into(),
        );
    }
    case.actions.insert(
        0,
        NewNode {
            database_dir: Some(String::new()),
            ..Default::default()
        }
        .into(),
    );
    case.actions.insert(1, copy_module(&path).into());
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.lens.prepared_path_bytes")]
fn prepared_bytes_survive_replacement_deletion_and_restart() {
    scenario(false, false, false, integration_test::scenario_id!());
}

#[test]
#[mantra_macros::req_test("defra.lens.legacy_path_bytes")]
fn legacy_path_recovers_stored_bytes_without_the_file() {
    scenario(true, false, false, integration_test::scenario_id!());
}

#[test]
#[mantra_macros::req_test("defra.lens.legacy_path_bytes")]
fn legacy_missing_blocks_refuses_mutable_path_fallback() {
    scenario(true, true, false, integration_test::scenario_id!());
}

#[test]
#[mantra_macros::req_test("defra.lens.prepared_path_bytes")]
fn transaction_commits_prepared_bytes_after_path_replacement() {
    scenario(false, false, true, integration_test::scenario_id!());
}

#[test]
#[mantra_macros::req_test("defra.lens.prepared_path_bytes")]
fn migration_transaction_publishes_prepared_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("copy.wasm");
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            copy_module(&path).into(),
            AddCollection {
                sdl: "type Users { name: String age: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "John", "age": 40})),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"yearsLived","Kind":"Int"}}]"#.into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            ConfigureMigration {
                txn: Some(0),
                source_version_id: "bafyreihsneodeja4lfer5puptim3lkwvketyckrmkhfpgxm67ch5wenjwq".into(),
                destination_version_id: "bafyreibyixl6ep6xsp5bftajqbl7rogm6xdunwc327p6izbgwsnk6gqg4e".into(),
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        path: format!("file://{}", path.display()),
                        arguments: json!({"src": "age", "dst": "yearsLived"}),
                    }]),
                },
                ..Default::default()
            }
            .into(),
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(b"not a WASM module".to_vec()),
                ..Default::default()
            }
            .into(),
            TxnCommit { txn: 0, ..Default::default() }.into(),
            Request {
                request: "{ Users { name age yearsLived } }".into(),
                expected_data: json!({"Users": [{"name": "John", "age": 40, "yearsLived": 40}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

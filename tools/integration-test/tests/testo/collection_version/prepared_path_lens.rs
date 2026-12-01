use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, AddView, LensFile, NewNode, Request, Restart, TxnBegin,
    TxnCommit,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn scenario(legacy: bool, missing_blocks: bool, transactional: bool, id: &'static str) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("copy.wasm");
    let module = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../lenses/target/wasm32-unknown-unknown/debug/rust_wasm32_copy.wasm");
    std::fs::copy(module, &path).unwrap();
    let mut case = TestCase {
        id,
        client_types: Some(&[ClientType::InProcess]),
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
    case.actions.insert(
        0,
        NewNode {
            database_dir: Some(String::new()),
            ..Default::default()
        }
        .into(),
    );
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

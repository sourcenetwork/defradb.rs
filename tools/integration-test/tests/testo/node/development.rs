//! Development mode is a node option: the flag `defradb start --development`
//! reads turns it on for the node, and a node without it refuses what only a
//! development node serves (a dump, a purge, a backup export or import, a
//! lens module read from a file on its disk). The core makes that check, so
//! every client meets it alike: the embedded node, HTTP and the CLI.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddLens, ExportBackup, ImportBackup, ListLenses, NewNode,
    PrintDump, Request,
};
use integration_test::m;
use integration_test::scenario::identity::did;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const DEVELOPMENT: &[&str] = &["--development", "--no-p2p"];
const NOT_DEVELOPMENT: &[&str] = &["--no-p2p"];

const BACKUP_REFUSED: &str = "operation not permitted whilst development mode is disabled";

/// A node `defradb start <flags>` would run, with one document in its store,
/// captured as `doc0`.
fn node_with_a_document(flags: &[&str]) -> Vec<ActionInstance<Actions>> {
    vec![
        NewNode {
            start_args: flags.iter().copied().map(Text::from).collect(),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: Common {
                capture: captures([("doc0", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// The node's users, by name, must be `names`.
fn users_are(names: &[&str]) -> ActionInstance<Actions> {
    let users: Vec<_> = names.iter().map(|name| json!({ "name": name })).collect();
    Request {
        request: "query { User { name } }".into(),
        expected_data: json!({ "User": m::unordered(json!(users)) }),
        ..Default::default()
    }
    .into()
}

/// A lens whose module the node reads from a file on its disk.
fn lens_from_a_file() -> Lens {
    Lens {
        lenses: Some(vec![LensModule {
            path: "bin/lenses/set-default.wasm".into(),
            arguments: json!({ "dst": "name", "value": "Fred" }),
        }]),
    }
}

fn lens_count(count: usize) -> ActionInstance<Actions> {
    ListLenses {
        expected_count: json!({ "count": count }),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<ActionInstance<Actions>>) {
    TestCase {
        id,
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.development.dump")]
fn a_development_node_serves_the_dump() {
    let mut actions = node_with_a_document(DEVELOPMENT);
    actions.push(
        PrintDump {
            expected_data: json!({ "listsKeys": true }),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.node_options.development")]
fn a_node_is_not_in_development_mode_by_default() {
    let mut actions = node_with_a_document(NOT_DEVELOPMENT);
    actions.push(
        PrintDump {
            expected_error: Some("dump is only available in development mode".into()),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

/// A development node exports its document and imports the file back: the
/// document is there once, as before.
#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn a_development_node_exports_and_imports_a_backup() {
    let mut actions = node_with_a_document(DEVELOPMENT);
    actions.extend([
        ExportBackup {
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
            }),
            ..Default::default()
        }
        .into(),
        ImportBackup::default().into(),
        users_are(&["Shahzad"]),
    ]);
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn a_node_out_of_development_mode_refuses_a_backup_export() {
    let mut actions = node_with_a_document(NOT_DEVELOPMENT);
    actions.push(
        ExportBackup {
            expected_error: Some(BACKUP_REFUSED.into()),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

/// The refusal comes before the file is read: what the file holds does not
/// matter.
#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn a_node_out_of_development_mode_refuses_a_backup_import() {
    let mut actions = node_with_a_document(NOT_DEVELOPMENT);
    actions.extend([
        ImportBackup {
            import_content: "any bytes".into(),
            expected_error: Some(BACKUP_REFUSED.into()),
            ..Default::default()
        }
        .into(),
        users_are(&["Shahzad"]),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// With node access control on, a backup export or import is the
/// `backup-export` or `backup-import` permission's to allow, development mode
/// or not (`defra.backup.car.access`): a node out of development mode
/// refuses a caller without it as not authorized, and lets its owner export
/// and import.
#[test]
#[mantra_macros::req_test("defra.backup.car.access")]
fn a_node_with_node_access_control_backs_up_by_permission_out_of_development_mode() {
    let mut actions = vec![
        NewNode {
            development: Some(false),
            start_args: vec![
                Text::from("--no-p2p"),
                Text::from("--node-acp-owner"),
                Text::from(did(1)),
            ],
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    actions.extend([
        ExportBackup {
            expected_error: Some(
                "not authorized to perform operation. Permission: backup-export".into(),
            ),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        ExportBackup {
            expected_data: json!({
                "kind": "full",
                "collections": "all",
                "holds": [{ "name": "User", "documents": 1 }],
            }),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        ImportBackup {
            expected_error: Some(
                "not authorized to perform operation. Permission: backup-import".into(),
            ),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        ImportBackup {
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.node_options.development.lens_path")]
fn a_development_node_reads_a_lens_module_from_a_file() {
    run(
        integration_test::scenario_id!(),
        vec![
            NewNode {
                start_args: DEVELOPMENT.iter().copied().map(Text::from).collect(),
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: lens_from_a_file(),
                ..Default::default()
            }
            .into(),
            lens_count(1),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.node_options.development.lens_path")]
fn a_node_out_of_development_mode_refuses_a_lens_module_from_a_file() {
    run(
        integration_test::scenario_id!(),
        vec![
            NewNode {
                start_args: NOT_DEVELOPMENT.iter().copied().map(Text::from).collect(),
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: lens_from_a_file(),
                expected_error: Some(
                    "file path not allowed: a lens module is read from a file path only in \
                     development mode; use inline module bytes instead"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            lens_count(0),
        ],
    );
}

//! The block and store backups of a node, run from a peer
//! (`defra.net.p2p_rpc.backup`). Only an embedding application calls a peer,
//! so these run under the in-process client.

use defra_p2p_adapter::rpc::frame::{Operation, MAX_MESSAGE};
use defra_p2p_adapter::rpc::StoreBackupOperation;
use integration_test::actions::{
    Actions, AddCollection, AddDoc, CallPeer, ExportFromPeer, ImportToPeer, NewNode, PeerOperation,
    Request, RpcLimitsSpec,
};
use integration_test::m;
use serde_json::{json, Value};

use super::p2p_rpc::{ask, enable_nac, nodes_with, on, run, NAC_OFF, OWNER, STRANGER};

const READ: &str = "query { Users { name } }";
const NOT_EXPORT: &str = "not authorized to perform operation. Permission: backup-export";
const NOT_IMPORT: &str = "not authorized to perform operation. Permission: backup-import";
const NOT_STORE: &str = "not authorized to perform operation. Permission: backup-store";

/// A caller, and two nodes that serve it in development mode: `target`, which
/// holds the documents, and `mirror`.
fn peers() -> Vec<Actions> {
    let node = |name: &str, seed: Option<u64>| -> Actions {
        NewNode {
            network: true,
            node_identity_seed: seed,
            development: seed.map(|_| true),
            common: on(name, None),
            ..Default::default()
        }
        .into()
    };
    vec![
        node("caller", None),
        node("target", Some(1)),
        node("mirror", Some(2)),
    ]
}

pub(super) fn users_as(node: &str, identity: Option<u64>) -> Actions {
    AddCollection {
        sdl: "type Users { name: String }".into(),
        common: on(node, identity),
        ..Default::default()
    }
    .into()
}

fn users(node: &str) -> Actions {
    users_as(node, None)
}

fn add(node: &str, name: &str) -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": name })),
        common: on(node, None),
        ..Default::default()
    }
    .into()
}

pub(super) fn holds(node: &str, names: &[&str]) -> Actions {
    let users: Vec<Value> = names.iter().map(|name| json!({ "name": name })).collect();
    Request {
        request: READ.into(),
        expected_data: json!({ "Users": m::unordered(Value::Array(users)) }),
        common: on(node, None),
        ..Default::default()
    }
    .into()
}

fn export(file: &str, parents: &[&str], documents: u64) -> Actions {
    export_of(file, parents, documents).into()
}

pub(super) fn export_of(file: &str, parents: &[&str], documents: u64) -> ExportFromPeer {
    ExportFromPeer {
        target: "target".into(),
        file: file.into(),
        parents: parents.iter().map(|name| (*name).into()).collect(),
        expected_data: json!({
            "kind": if parents.is_empty() { "full" } else { "incremental" },
            "collections": "all",
            "holds": [{ "name": "Users", "documents": documents }],
        }),
        common: on("caller", None),
        ..Default::default()
    }
}

pub(super) fn import(target: &str, file: &str) -> ImportToPeer {
    ImportToPeer {
        target: target.into(),
        file: file.into(),
        expected_data: json!({}),
        common: on("caller", None),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.export")]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn a_backup_exported_from_a_peer_imports_into_another_with_the_same_documents() {
    run(vec![
        peers(),
        vec![
            users("target"),
            add("target", "Ada"),
            add("target", "Grace"),
            export("full.car", &[], 2),
            import("mirror", "full.car").into(),
            holds("mirror", &["Ada", "Grace"]),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.export")]
fn an_incremental_backup_from_a_peer_applies_on_top_of_its_parent() {
    run(vec![
        peers(),
        vec![
            users("target"),
            add("target", "Ada"),
            export("full.car", &[], 1),
            add("target", "Grace"),
            export("inc.car", &["full.car"], 1),
            import("mirror", "full.car").into(),
            holds("mirror", &["Ada"]),
            import("mirror", "inc.car").into(),
            holds("mirror", &["Ada", "Grace"]),
        ],
    ]);
}

/// A node with no `max_backup_size` bounds the parent chain a peer sends by
/// its own bound, and refuses a chain past it as an upload over the cap is.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.export")]
fn a_parent_chain_past_the_spool_bound_is_refused_as_an_upload_over_the_cap_is() {
    let tight = NewNode {
        network: true,
        node_identity_seed: Some(3),
        development: Some(true),
        rpc_limits: Some(Box::new(RpcLimitsSpec {
            chain_spool_bytes: Some(64),
            ..Default::default()
        })),
        common: on("tight", None),
        ..Default::default()
    };
    run(vec![
        peers(),
        vec![
            tight.into(),
            users("target"),
            add("target", "Ada"),
            export("full.car", &[], 1),
            ExportFromPeer {
                target: "tight".into(),
                file: "inc.car".into(),
                parents: vec!["full.car".into()],
                expected_data: Value::Null,
                expected_error: Some("backup is larger than max_backup_size: 64 bytes".into()),
                expected_refusal: json!({ "status": 413 }),
                common: on("caller", None),
                ..Default::default()
            }
            .into(),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup")]
fn a_backup_larger_than_one_message_crosses_a_peer_whole() {
    // Text that does not compress, so the backup is larger than one message,
    // in documents small enough for one backup section each.
    let noise = |seed: u64| {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ seed;
        let mut noise = String::new();
        while noise.len() < 6 << 20 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            noise.push_str(&format!("{state:016x}"));
        }
        noise
    };
    let mut steps = vec![users("target")];
    steps.extend((1..=6).map(|seed| add("target", &noise(seed))));
    steps.extend([
        add("target", "Ada"),
        ExportFromPeer {
            min_bytes: MAX_MESSAGE as u64 + 1,
            ..export_of("big.car", &[], 7)
        }
        .into(),
        import("mirror", "big.car").into(),
        Request {
            request: "query { Users(filter: {name: {_eq: \"Ada\"}}) { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Ada" }] }),
            common: on("mirror", None),
            ..Default::default()
        }
        .into(),
    ]);
    run(vec![peers(), steps]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn a_cut_import_records_nothing_finished_and_runs_again_and_a_refused_one_is_told() {
    run(vec![
        peers(),
        vec![
            users("target"),
            add("target", "Ada"),
            add("target", "Grace"),
            export("full.car", &[], 2),
            // The source fails after a part of the file: the peer is left with a
            // file that has no end, and the caller is told its own source failed.
            ImportToPeer {
                cut_after: Some(200),
                expected_data: Value::Null,
                expected_error: Some("the upload's source failed: the test cut the upload".into()),
                ..import("mirror", "full.car")
            }
            .into(),
            import("mirror", "full.car").into(),
            holds("mirror", &["Ada", "Grace"]),
            // A file that is no backup is refused with the HTTP import's text.
            ImportToPeer {
                import_content: "not a backup".into(),
                expected_data: Value::Null,
                expected_error: Some("the file is not a DefraDB backup".into()),
                expected_refusal: json!({ "status": 400 }),
                ..import("mirror", "garbage.car")
            }
            .into(),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
#[mantra_macros::req_test("defra.backup.car.import.size")]
fn an_upload_is_bounded_by_the_nodes_cap_before_it_is_read() {
    let capped = NewNode {
        network: true,
        node_identity_seed: Some(3),
        development: Some(true),
        serve_http: true,
        max_backup_size: Some(64),
        common: on("capped", None),
        ..Default::default()
    };
    let refused = |status, error: &str, undeclared| -> Actions {
        ImportToPeer {
            expected_data: Value::Null,
            expected_error: Some(error.into()),
            expected_refusal: json!({ "status": status }),
            undeclared,
            ..import("capped", "full.car")
        }
        .into()
    };
    run(vec![
        peers(),
        vec![
            capped.into(),
            users("target"),
            add("target", "Ada"),
            export("full.car", &[], 1),
            refused(
                411,
                "backup import needs a Content-Length when max_backup_size is set",
                true,
            ),
            refused(
                413,
                "backup is larger than max_backup_size: 64 bytes",
                false,
            ),
            Request {
                request: "query { __type(name: \"Users\") { name } }".into(),
                expected_data: json!({ "__type": null }),
                common: on("capped", None),
                ..Default::default()
            }
            .into(),
        ],
    ]);
}

/// A store backup as it is listed: the sizes and times change from run to run.
fn backup(id: u64) -> Value {
    json!({ "id": id, "bytes": m::positive(), "createdAt": m::positive(), "files": m::positive() })
}

fn store(operation: StoreBackupOperation) -> PeerOperation {
    PeerOperation::Api(Box::new(Operation::StoreBackup(operation)))
}

fn on_disk() -> NewNode {
    NewNode {
        database_dir: Some(String::new()),
        serve_http: true,
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.store")]
fn store_backups_on_a_peer_answer_as_its_http_api_does() {
    let call = |operation, data: Value| CallPeer {
        expected_data: data,
        same_as_http: true,
        ..ask(None, store(operation))
    };
    run(vec![
        nodes_with(true, on_disk()),
        vec![
            // A create runs once, and what it made is listed by both.
            CallPeer {
                expected_data: backup(1),
                ..ask(None, store(StoreBackupOperation::Create))
            }
            .into(),
            CallPeer {
                expected_data: backup(2),
                ..ask(None, store(StoreBackupOperation::Create))
            }
            .into(),
            call(StoreBackupOperation::List, json!([backup(1), backup(2)])).into(),
            call(StoreBackupOperation::Purge { keep: 1 }, Value::Null).into(),
            call(StoreBackupOperation::List, json!([backup(2)])).into(),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.store")]
fn a_store_backup_is_refused_by_a_transaction_and_by_what_the_http_api_refuses() {
    let refused = |identity, operation, txn, error: &str| -> Actions {
        CallPeer {
            expected_error: Some(error.into()),
            same_as_http: true,
            txn,
            ..ask(identity, store(operation))
        }
        .into()
    };
    run(vec![
        nodes_with(false, on_disk()),
        enable_nac(),
        vec![
            ask(Some(OWNER), PeerOperation::Begin).into(),
            refused(
                Some(OWNER),
                StoreBackupOperation::List,
                Some(0),
                "store backups do not run in a transaction",
            ),
            refused(Some(STRANGER), StoreBackupOperation::List, None, NOT_STORE),
            refused(
                Some(STRANGER),
                StoreBackupOperation::Create,
                None,
                NOT_STORE,
            ),
            refused(
                Some(STRANGER),
                StoreBackupOperation::Purge { keep: 0 },
                None,
                NOT_STORE,
            ),
            refused(None, StoreBackupOperation::List, None, NOT_STORE),
            CallPeer {
                expected_data: json!([]),
                same_as_http: true,
                ..ask(Some(OWNER), store(StoreBackupOperation::List))
            }
            .into(),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup")]
fn a_backup_needs_its_permission_and_node_access_control() {
    let refused = |identity, export: bool, error: &str| -> Actions {
        match export {
            true => ExportFromPeer {
                target: "target".into(),
                expected_error: Some(error.into()),
                expected_refusal: json!({ "status": [401, 403] }),
                common: on("caller", identity),
                ..Default::default()
            }
            .into(),
            false => ImportToPeer {
                expected_error: Some(error.into()),
                expected_refusal: json!({ "status": [401, 403] }),
                common: on("caller", identity),
                ..import("target", "full.car")
            }
            .into(),
        }
    };
    run(vec![
        // Node access control was never set up: nothing is served.
        nodes_with(false, NewNode::default()),
        vec![
            ImportToPeer {
                import_content: "not read".into(),
                expected_error: Some(NAC_OFF.into()),
                expected_refusal: json!({ "status": [401, 403] }),
                common: on("caller", Some(STRANGER)),
                ..import("target", "full.car")
            }
            .into(),
            refused(None, true, NAC_OFF),
            refused(Some(OWNER), true, NAC_OFF),
        ],
        enable_nac(),
        vec![
            users_as("target", Some(OWNER)),
            ExportFromPeer {
                target: "target".into(),
                file: "full.car".into(),
                expected_data: json!({ "kind": "full", "collections": "all", "holds": [{ "name": "Users", "documents": 0 }] }),
                common: on("caller", Some(OWNER)),
                ..Default::default()
            }
            .into(),
            refused(Some(STRANGER), true, NOT_EXPORT),
            refused(None, true, NOT_EXPORT),
            refused(Some(STRANGER), false, NOT_IMPORT),
            refused(None, false, NOT_IMPORT),
            ImportToPeer {
                common: on("caller", Some(OWNER)),
                ..import("target", "full.car")
            }
            .into(),
        ],
    ]);
}

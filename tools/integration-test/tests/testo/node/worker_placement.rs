//! Test nodes run many to a host, and each process's CPU ledger knows only
//! itself, so the harness runs them unpinned. The nodes here that keep the
//! product's default show that it still pins on Linux.

use integration_test::actions::{Actions, AddCollection, Request};
use integration_test::nodes::{NodeSpec, ProcessBinary, ProcessStart};
use integration_test::test_case::State;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;
use testo::prelude::Multiplier;

/// Start a node, in this process or as `defradb start` in one of its own,
/// create a document, query it, and answer what the node reports of its
/// workers.
fn worker_report(launched: bool, product_placement: bool) -> String {
    let (client, process) = match launched {
        true => (ClientType::RustHttp, Some(ProcessBinary::Rust)),
        false => (ClientType::InProcess, None),
    };
    let mut spec = NodeSpec::default();
    spec.process = process;
    spec.process_start = ProcessStart {
        default_store: Some("memory".to_owned()),
        no_p2p: true,
        ..Default::default()
    };
    spec.without_hub = true;
    spec.product_placement = product_placement;
    // No `Connect`: under nextest the node asked for here is the only one in
    // this process, so a pinned one finds every CPU free.
    let mut state = State::default();
    state.client_type = Some(client);
    state.try_start_node("db", spec).expect("start the node");
    let create_and_query: [ActionInstance<Actions>; 3] = [
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_User(input: {name: "Ann"}) { name } }"#.into(),
            expected_data: json!({"add_User": [{"name": "Ann"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ User { name } }".into(),
            expected_data: json!({"User": [{"name": "Ann"}]}),
            ..Default::default()
        }
        .into(),
    ];
    // A launched node is reached over HTTP, so each action takes the client's
    // form. The `Connect` that `apply` puts first would replace the node.
    let state = testo::action::execute(state, &client.apply(&create_and_query)[1..]);
    let node = state.node("db").expect("a running node");
    match launched {
        true => node
            .started()
            .expect("a process node")
            .boot_log()
            .lines()
            .find(|line| line.contains("worker pool started"))
            .expect("the node says how its workers are placed")
            .to_owned(),
        false => node
            .embedded()
            .expect("an in-process node")
            .database()
            .pool()
            .expect("the node's worker pool")
            .report()
            .to_string(),
    }
}

#[test]
fn harness_nodes_run_their_workers_unpinned() {
    for launched in [false, true] {
        let report = worker_report(launched, false);
        assert!(
            report.contains("unpinned: unpinned on "),
            "launched {launched}: {report}"
        );
    }
}

/// macOS pins nothing, so its default is unpinned.
#[test]
fn a_node_given_no_placement_keeps_the_product_default() {
    for launched in [false, true] {
        let report = worker_report(launched, true);
        let kept = match cfg!(target_os = "linux") {
            // Every worker pinned: a partly pinned pool also counts the
            // workers left "unpinned on".
            true => report.contains("pinned: pinned on ") && !report.contains("unpinned on "),
            false => report.contains("unpinned: unpinned on "),
        };
        assert!(kept, "launched {launched}: {report}");
    }
}

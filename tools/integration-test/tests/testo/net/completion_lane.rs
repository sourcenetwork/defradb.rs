//! A node's completion lane (`net.p2p_max_active_completions`): each node is a
//! `defradb start` process, so the setting goes through the CLI's own P2P
//! setup, and its sync status says what it runs with.

use std::collections::BTreeMap;

use integration_test::actions::{Actions, NewNode, SyncCounters};
use integration_test::nodes::ProcessBinary;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;

const CAPACITY: &str = "request_dispatch/completion_capacity";
/// `regolith::sync::Semaphore::MAX_PERMITS`.
const MOST: u64 = (usize::MAX >> 6) as u64;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// A process node named `name` with the flag set to `flag` and the config
/// file's key to `file`, whose status must report `expected`.
fn node(name: &str, flag: Option<&str>, file: Option<u64>, expected: u64) -> Vec<Actions> {
    // A process node asks for no P2P by default.
    let mut start_args = vec!["--no-p2p=false".into()];
    if let Some(value) = flag {
        start_args.extend(["--p2p-max-active-completions".into(), value.into()]);
    }
    let limit = BTreeMap::from([(CAPACITY.to_owned(), expected)]);
    vec![
        NewNode {
            start_args,
            go_config: file.map(|value| format!("net:\n  p2p_max_active_completions: {value}\n")),
            process: Some(ProcessBinary::Rust),
            common: on(name),
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_least: limit.clone(),
            at_most: limit,
            common: on(name),
            ..Default::default()
        }
        .into(),
    ]
}

fn run(id: &'static str, nodes: Vec<Vec<Actions>>) {
    TestCase {
        id,
        actions: nodes.into_iter().flatten().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.p2p.completion_lane")]
fn the_configured_completion_capacity_reaches_the_node() {
    run(
        integration_test::scenario_id!(),
        vec![
            node("unset", None, None, 16),
            node("flag", Some("5"), None, 5),
            node("file", None, Some(7), 7),
            node("flag_over_file", Some("5"), Some(7), 5),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.p2p.completion_lane")]
fn a_completion_capacity_out_of_range_is_brought_into_it() {
    run(
        integration_test::scenario_id!(),
        vec![
            node("none", Some("0"), None, 1),
            node("too_many", Some(&(MOST + 1).to_string()), None, MOST),
        ],
    );
}

//! Development mode is a node option: the flag `defradb start --development`
//! reads turns it on for the node, and a node without it refuses what only a
//! development node serves. Those gates sit in the HTTP API until the core
//! carries them (#3717), so only the HTTP and CLI clients meet them.

use integration_test::actions::{Actions, AddCollection, AddDoc, NewNode, PrintDump};
use integration_test::scenario::Text;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

/// A node `defradb start <flags>` would run, with one document in its store.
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
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.node_options.development")]
fn a_development_node_serves_the_dump() {
    let mut actions = node_with_a_document(&["--development"]);
    actions.push(
        PrintDump {
            expected_data: json!({ "listsKeys": true }),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.node_options.development")]
fn a_node_is_not_in_development_mode_by_default() {
    let mut actions = node_with_a_document(&["--no-p2p"]);
    actions.push(
        PrintDump {
            expected_error: Some("dump is only available in development mode".into()),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        actions,
        ..Default::default()
    }
    .execute();
}

//! A node started with store sizing flags or config keys opens its store with
//! them and serves requests; a sizing the store cannot hold is refused before
//! it opens.

use integration_test::actions::{Actions, AddCollection, AddDoc, NewNode, Request, Restart};
use integration_test::scenario::Text;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn node(start_args: &[&str]) -> NewNode {
    NewNode {
        start_args: start_args.iter().map(|arg| Text::from(*arg)).collect(),
        ..Default::default()
    }
}

fn refused(start_args: &[&str], error: &str) -> Actions {
    NewNode {
        expected_error: Some(error.into()),
        ..node(start_args)
    }
    .into()
}

/// A write and a read that the tuned store has to serve.
fn round_trip() -> Vec<Actions> {
    vec![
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
        users(),
    ]
}

fn users() -> Actions {
    Request {
        request: "query { User { name } }".into(),
        expected_data: json!({ "User": [{ "name": "Shahzad" }] }),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning")]
fn a_node_started_with_a_memory_budget_serves_requests() {
    let mut actions = vec![node(&[
        "--store-memory-budget",
        "16777216",
        "--store-block-cache-size",
        "0",
    ])
    .into()];
    actions.extend(round_trip());
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning")]
fn an_on_disk_node_with_the_embedded_profile_keeps_its_documents() {
    let mut actions = vec![NewNode {
        database_dir: Some("tuned".into()),
        ..node(&[
            "--store-profile",
            "embedded",
            "--store-memory-budget",
            "33554432",
        ])
    }
    .into()];
    actions.extend(round_trip());
    actions.extend([Restart::default().into(), users()]);
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning")]
fn store_tuning_config_keys_are_read_from_yaml() {
    let mut actions = vec![NewNode {
        go_config: Some(
            "datastore:\n  memory_budget: 67108864\n  block_cache_size: 8388608\n  write_buffer_size: 2097152\n"
                .into(),
        ),
        ..Default::default()
    }
    .into()];
    actions.extend(round_trip());
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.storage.tuning.validation")]
fn a_store_sizing_the_store_cannot_hold_is_refused() {
    run(
        integration_test::scenario_id!(),
        vec![
            refused(
                &["--store-memory-budget", "16777215"],
                "invalid config: store memory budget 16777215 bytes is below the minimum of \
                 16777216 bytes",
            ),
            refused(
                &["--store-write-buffer-size", "0"],
                "invalid config: store write buffer size must be greater than 0 bytes",
            ),
            refused(
                &[
                    "--store-memory-budget",
                    "16777216",
                    "--store-block-cache-size",
                    "12582912",
                    "--store-write-buffer-size",
                    "1048576",
                ],
                "invalid config: store memory budget 16777216 bytes cannot hold a 12582912-byte \
                 block cache and the 10485760 bytes of memtables 2 1048576-byte write buffers \
                 with 1048576-byte arena chunks may take",
            ),
            refused(
                &["--store", "memory", "--store-profile", "embedded"],
                "invalid config: store profile embedded sizes an on-disk store; a memory store \
                 keeps the memory preset, so leave datastore.store_profile (--store-profile) at \
                 server",
            ),
            refused(
                &["--store-profile", "bogus"],
                "invalid config: invalid store profile 'bogus': expected 'server', 'embedded', or \
                 'wasm'",
            ),
        ],
    );
}

/// Sizing is checked once `start` has applied its flags, so a valid flag
/// replaces an invalid value in `config.yaml`.
#[test]
#[mantra_macros::req_test("defra.storage.tuning.validation")]
fn a_start_flag_replaces_an_invalid_config_value() {
    let mut actions = vec![NewNode {
        go_config: Some("datastore:\n  memory_budget: 1\n".into()),
        ..node(&["--store-memory-budget", "67108864"])
    }
    .into()];
    actions.extend(round_trip());
    run(integration_test::scenario_id!(), actions);
}

/// With no flag over it, the invalid value is refused when the node opens its
/// store with it.
#[test]
#[mantra_macros::req_test("defra.storage.tuning.validation")]
fn an_invalid_config_value_is_refused_when_the_store_opens() {
    run(
        integration_test::scenario_id!(),
        vec![NewNode {
            go_config: Some("datastore:\n  memory_budget: 1\n".into()),
            expected_error: Some(
                "store memory budget 1 bytes is below the minimum of 16777216 bytes".into(),
            ),
            ..Default::default()
        }
        .into()],
    );
}

/// A NodeBuilder cannot apply CLI tuning beside the explicit options that
/// install a commit fault env.
#[test]
#[mantra_macros::req_test("defra.storage.tuning.validation")]
fn a_node_builder_refuses_tuning_over_explicit_regolith_options() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![NewNode {
            commit_fault: true,
            expected_error: Some(
                "store tuning and a store profile do not apply over explicit regolith options; \
                 size the regolith options themselves"
                    .into(),
            ),
            ..node(&["--store-memory-budget", "67108864"])
        }
        .into()])
    }
    .execute();
}

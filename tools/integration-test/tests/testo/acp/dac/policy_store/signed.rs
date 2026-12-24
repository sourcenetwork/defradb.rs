//! A policy its owner signs on the client: the same signed record is the
//! same policy, with the same ID, on every node it is submitted to.

use integration_test::actions::{GetDACPolicyRevisions, NewNode, SignedDACPolicy};
use integration_test::m;
use integration_test::scenario::identity::did;
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::common::{grown, Action, FIRST};

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const OWNER: u64 = 1;

fn node(name: &str) -> Action {
    NewNode {
        common: on(name, None),
        ..Default::default()
    }
    .into()
}

fn on(node: &str, seed: Option<u64>) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: seed,
        ..Default::default()
    }
}

fn run(actions: Vec<Action>, clients: &'static [ClientType]) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(clients),
        ..Default::default()
    }
    .execute();
}

/// The owner signs `FIRST` as a genesis and submits it to `node`.
fn sign_on(node: &str, nonce: Option<&str>, expected: Value, capture: &[(&str, &str)]) -> Action {
    SignedDACPolicy {
        policy: FIRST.into(),
        nonce: nonce.map(str::to_owned),
        expected_data: expected,
        common: Common {
            capture: capture
                .iter()
                .map(|(n, p)| ((*n).to_owned(), (*p).to_owned()))
                .collect(),
            ..on(node, Some(OWNER))
        },
        ..Default::default()
    }
    .into()
}

/// The record captured as `record` submitted to `node` by `seed`.
fn submit_on(node: &str, seed: Option<u64>, record: &str, expected: Result<Value, &str>) -> Action {
    let (expected_data, expected_error) = match expected {
        Ok(data) => (data, None),
        Err(error) => (Value::Null, Some(error.to_owned())),
    };
    SignedDACPolicy {
        record: Some(Text::reference(record)),
        expected_data,
        expected_error,
        common: on(node, seed),
        ..Default::default()
    }
    .into()
}

/// The genesis as it is stored.
fn genesis() -> Value {
    json!({
        "PolicyID": m::r("p"),
        "CID": m::r("g"),
        "Owner": did(OWNER),
        "State": "current",
        "Record": m::r("record"),
    })
}

fn revisions_on(node: &str, expected: Value) -> Action {
    GetDACPolicyRevisions {
        policy_id: Text::reference("p"),
        expected_data: json!({ "revisions": expected }),
        common: on(node, Some(OWNER)),
        ..Default::default()
    }
    .into()
}

/// The owner's signed genesis, submitted to a second node and to it again,
/// is one policy with one ID and one revision, which the owner signed.
#[test]
#[mantra_macros::req_test("defra.acp.policy_store.signed")]
fn the_same_signed_genesis_is_one_policy_on_two_nodes() {
    run(
        vec![
            node("db0"),
            node("db1"),
            sign_on(
                "db0",
                None,
                json!({
                    "PolicyID": m::nonempty_string(),
                    "CID": m::cid(),
                    "Owner": did(OWNER),
                    "State": "current",
                    "Record": m::nonempty_string(),
                }),
                &[("p", "/PolicyID"), ("g", "/CID"), ("record", "/Record")],
            ),
            submit_on("db1", None, "record", Ok(genesis())),
            submit_on("db1", Some(2), "record", Ok(genesis())),
            revisions_on(
                "db1",
                json!([{
                    "PolicyID": m::r("p"),
                    "CID": m::r("g"),
                    "Owner": did(OWNER),
                    "State": "current",
                }]),
            ),
        ],
        CLIENTS,
    );
}

/// The same key, text and nonce sign the same record: signing again on
/// another node gives the policy the same ID; another nonce another policy.
#[test]
#[mantra_macros::req_test("defra.acp.policy_store.signed")]
fn signing_the_same_text_again_reproduces_the_policy() {
    run(
        vec![
            node("db0"),
            node("db1"),
            sign_on(
                "db0",
                None,
                json!({
                    "PolicyID": m::nonempty_string(),
                    "CID": m::cid(),
                    "Owner": did(OWNER),
                    "State": "current",
                    "Record": m::nonempty_string(),
                }),
                &[("p", "/PolicyID"), ("g", "/CID"), ("record", "/Record")],
            ),
            SignedDACPolicy {
                policy: FIRST.into(),
                one_step: true,
                expected_data: json!({
                    "PolicyID": m::r("p"),
                    "CID": m::r("g"),
                    "Owner": did(OWNER),
                    "State": "current",
                }),
                common: on("db1", Some(OWNER)),
                ..Default::default()
            }
            .into(),
            sign_on(
                "db1",
                Some("second"),
                json!({
                    "PolicyID": m::not(m::r("p")),
                    "CID": m::cid(),
                    "Owner": did(OWNER),
                    "State": "current",
                    "Record": m::nonempty_string(),
                }),
                &[],
            ),
        ],
        CLIENTS,
    );
}

/// A later revision its owner signed follows on every node that holds the
/// genesis; one signed by anyone else is refused, and so is one of a policy
/// the node does not hold.
#[test]
#[mantra_macros::req_test("defra.acp.policy_store.signed")]
fn a_revision_its_owner_signed_follows_on_every_node() {
    let revision = |seed: u64, capture: &[(&str, &str)], expected: Result<Value, &str>| {
        let (expected_data, expected_error) = match expected {
            Ok(data) => (data, None),
            Err(error) => (Value::Null, Some(error.to_owned())),
        };
        SignedDACPolicy {
            policy: grown(),
            policy_id: Some(Text::reference("p")),
            follows: Some(Text::reference("g")),
            expected_data,
            expected_error,
            common: Common {
                capture: capture
                    .iter()
                    .map(|(n, p)| ((*n).to_owned(), (*p).to_owned()))
                    .collect(),
                ..on("db0", Some(seed))
            },
            ..Default::default()
        }
        .into()
    };
    run(
        vec![
            node("db0"),
            node("db1"),
            sign_on(
                "db0",
                None,
                json!({
                    "PolicyID": m::nonempty_string(),
                    "CID": m::cid(),
                    "Owner": did(OWNER),
                    "State": "current",
                    "Record": m::nonempty_string(),
                }),
                &[("p", "/PolicyID"), ("g", "/CID"), ("record", "/Record")],
            ),
            revision(
                2,
                &[],
                Err(&format!(
                    "it is signed by {}, but the owner of policy",
                    did(2)
                )),
            ),
            revision(
                OWNER,
                &[("r", "/CID"), ("revision", "/Record")],
                Ok(json!({
                    "PolicyID": m::r("p"),
                    "CID": m::cid(),
                    "Follows": m::r("g"),
                    "Owner": did(OWNER),
                    "State": "current",
                    "Record": m::nonempty_string(),
                })),
            ),
            submit_on("db1", None, "revision", Err("is not held")),
            submit_on("db1", None, "record", Ok(genesis())),
            submit_on(
                "db1",
                None,
                "revision",
                Ok(json!({
                    "PolicyID": m::r("p"),
                    "CID": m::r("r"),
                    "Follows": m::r("g"),
                    "Owner": did(OWNER),
                    "State": "current",
                    "Record": m::r("revision"),
                })),
            ),
        ],
        CLIENTS,
    );
}

/// What is not a signed record is refused, and nothing is stored.
#[test]
#[mantra_macros::req_test("defra.acp.policy_store.signed")]
fn what_is_not_a_signed_record_is_refused() {
    run(
        vec![
            node("db0"),
            SignedDACPolicy {
                record: Some(Text::from("a0")),
                expected_error: Some("is refused: failed to decode a signed record".to_owned()),
                common: on("db0", Some(OWNER)),
                ..Default::default()
            }
            .into(),
        ],
        CLIENTS,
    );
}

/// The CLI signs only with the owner's key.
#[test]
#[mantra_macros::req_test("defra.acp.policy_store.signed")]
fn the_cli_signs_only_with_a_key() {
    run(
        vec![
            node("db0"),
            SignedDACPolicy {
                policy: FIRST.into(),
                expected_error: Some(
                    "policy sign signs with the policy owner's key: pass --identity or --identity-name"
                        .to_owned(),
                ),
                common: on("db0", None),
                ..Default::default()
            }
            .into(),
        ],
        &[ClientType::Cli],
    );
}

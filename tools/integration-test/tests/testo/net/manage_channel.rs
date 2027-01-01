//! Who a node serves its P2P management channel to
//! (`defra.net.management_channel`).

use integration_test::actions::{
    Actions, AddCollection, Close, DisableNAC, ListP2PCollections, ManagePeerCollections, NewNode,
    Start,
};
use integration_test::scenario::identity::NODE_IDENTITY_BASE;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const NAC_OFF: &str = "P2P management refused: the managed node must have node access control \
                       enabled, or run in development mode";
const OWNER: u64 = 2;
const STRANGER: u64 = 3;
/// The managed node's own identity.
const NODE: u64 = NODE_IDENTITY_BASE + 1;

fn on(node: &str, identity: Option<u64>) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: identity,
        ..Default::default()
    }
}

/// A relay, and the node it manages.
fn nodes(development: bool) -> Vec<Actions> {
    vec![
        NewNode {
            network: true,
            common: on("relay", None),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            node_identity_seed: Some(1),
            development: Some(development),
            common: on("managed", None),
            ..Default::default()
        }
        .into(),
    ]
}

fn add_collection(author: Option<u64>) -> Actions {
    AddCollection {
        sdl: "type Users { name: String }".into(),
        common: on("managed", author),
        ..Default::default()
    }
    .into()
}

/// The managed node, started again with node access control on for [`OWNER`].
fn enable_nac() -> Vec<Actions> {
    vec![
        Close {
            keep_data: true,
            common: on("managed", None),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            node_identity_seed: Some(1),
            common: on("managed", Some(OWNER)),
            ..Default::default()
        }
        .into(),
    ]
}

fn add_users(actor: u64, refusal: Option<&str>) -> Actions {
    ManagePeerCollections {
        target: "managed".into(),
        add_collections: vec!["Users".into()],
        expected_error: refusal.map(Into::into),
        common: on("relay", Some(actor)),
        ..Default::default()
    }
    .into()
}

fn list_refused(actor: u64, refusal: &str) -> Actions {
    ManagePeerCollections {
        target: "managed".into(),
        expected_error: Some(refusal.into()),
        common: on("relay", Some(actor)),
        ..Default::default()
    }
    .into()
}

fn list(actor: u64, collections: &[&str]) -> Actions {
    ManagePeerCollections {
        target: "managed".into(),
        expected_data: json!({ "collections": collections }),
        common: on("relay", Some(actor)),
        ..Default::default()
    }
    .into()
}

/// What the managed node itself says it replicates.
fn replicates(reader: Option<u64>, collections: &[&str]) -> Actions {
    ListP2PCollections {
        expected_data: json!({ "collections": collections }),
        common: on("managed", reader),
        ..Default::default()
    }
    .into()
}

fn run(steps: Vec<Vec<Actions>>) {
    let mut case = TestCase::from_actions(steps.into_iter().flatten().collect());
    // Go has no management channel.
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.net.management_channel.nac_off")]
fn a_node_that_never_set_up_access_control_refuses_every_actor() {
    run(vec![
        nodes(false),
        vec![
            add_collection(None),
            add_users(STRANGER, Some(NAC_OFF)),
            list_refused(STRANGER, NAC_OFF),
            add_users(NODE, Some(NAC_OFF)),
            list_refused(NODE, NAC_OFF),
            replicates(None, &[]),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.management_channel.nac_off")]
fn disabling_access_control_closes_the_channel_to_its_owner_too() {
    run(vec![
        nodes(false),
        enable_nac(),
        vec![
            add_collection(Some(OWNER)),
            DisableNAC {
                common: on("managed", Some(OWNER)),
                ..Default::default()
            }
            .into(),
            add_users(OWNER, Some(NAC_OFF)),
            list_refused(OWNER, NAC_OFF),
            add_users(NODE, Some(NAC_OFF)),
            replicates(Some(OWNER), &[]),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.management_channel.nac_on")]
fn access_control_decides_who_manages_the_node() {
    run(vec![
        nodes(false),
        enable_nac(),
        vec![
            add_collection(Some(OWNER)),
            add_users(STRANGER, Some("unauthorized")),
            list_refused(STRANGER, "unauthorized"),
            replicates(Some(OWNER), &[]),
            add_users(OWNER, None),
            list(OWNER, &["Users"]),
            list(NODE, &["Users"]),
            replicates(Some(OWNER), &["Users"]),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.management_channel.development")]
fn a_development_node_without_access_control_serves_any_actor() {
    run(vec![
        nodes(true),
        vec![
            add_collection(None),
            add_users(STRANGER, None),
            list(STRANGER, &["Users"]),
            replicates(None, &["Users"]),
        ],
    ]);
}

//! Bringing a policy from a peer by name, and the refusals a sender sees:
//! a replicator for a collection whose policy peers will never take is
//! refused when it is added, and the operations listing says which
//! operations are attested.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddReplicator, ConnectPeers,
    GetRelationshipOperations, NewNode, PolicyPeers, SignedDACPolicy,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: reader
    types:
    - actor
  permissions:
  - name: read
    expr: reader
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: update
  - name: finalize
  - name: delete
"#;

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn on(node: &str, seed: Option<u64>) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: seed,
        ..Default::default()
    }
}

/// A networked node with an identity; with `signing` it holds its callers'
/// keys in process.
fn node(name: &str, seed: u64, signing: bool) -> Actions {
    NewNode {
        node_identity_seed: Some(seed),
        network: true,
        with_identity: true,
        enable_signing: signing,
        common: on(name, None),
        ..Default::default()
    }
    .into()
}

/// Identity 1 adds the policy and `Notes` on `node`: with `signed` it signs
/// the genesis itself, otherwise the node signs it for identity 1 when it
/// holds no key of it.
fn notes_on(node: &str, signed: bool) -> Vec<Actions> {
    let policy: Actions = match signed {
        true => SignedDACPolicy {
            policy: POLICY.into(),
            expected_data: m::object(json!({ "PolicyID": m::nonempty_string() })),
            common: Common {
                capture: captures([("p", "/PolicyID")]),
                ..on(node, Some(1))
            },
            ..Default::default()
        }
        .into(),
        false => AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("p", "/policyID")]),
                ..on(node, Some(1))
            },
            ..Default::default()
        }
        .into(),
    };
    vec![
        policy,
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Notes @policy(id: ""#),
                Text::reference("p"),
                Text::from(r#"", resource: "note") { text: String }"#),
            ]),
            common: on(node, Some(1)),
            ..Default::default()
        }
        .into(),
    ]
}

fn connect() -> Actions {
    ConnectPeers {
        target: "db1".into(),
        common: on("db0", None),
        ..Default::default()
    }
    .into()
}

fn run(actions: Vec<Actions>, clients: &'static [ClientType]) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(clients),
        ..Default::default()
    }
    .execute();
}

/// A node that holds neither the policy nor its collection asks its peer
/// for the policy by name and stores its genesis; asked for a policy the
/// peer does not use, it is told so.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.fetch")]
fn a_node_fetches_a_policy_from_its_peer_by_name() {
    let mut actions = vec![node("db0", 1, true), node("db1", 2, true)];
    actions.extend(notes_on("db0", true));
    actions.extend([
        connect(),
        PolicyPeers {
            policy_id: Some(Text::reference("p")),
            expected_data: json!({ "fetched": [m::object(json!({
                "Revisions": 1,
                "Versions": 0,
                "Operations": 0,
            }))] }),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(20_000),
                    interval_millis: Some(200),
                }),
                ..on("db1", None)
            },
            ..Default::default()
        }
        .into(),
        PolicyPeers {
            policy_id: Some(Text::from("not-a-policy")),
            expected_data: json!({ "fetched": [m::object(json!({
                "Error": m::substring("policy not-a-policy is not used by this node"),
            }))] }),
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions, CLIENTS);
}

/// On a node that holds no key of its callers, identity 1's policy is
/// attested: a replicator naming its collection is refused at once, and the
/// create of a document is listed as attested.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.refusals")]
#[mantra_macros::req_test("defra.acp.relationship_collection")]
fn a_replicator_for_an_attested_policy_is_refused_when_it_is_added() {
    let mut actions = vec![node("db0", 1, false), node("db1", 2, false)];
    actions.extend(notes_on("db0", false));
    actions.extend([
        connect(),
        AddReplicator {
            target: "db1".into(),
            collections: vec!["Notes".into()],
            expected_error: Some(
                "collection Notes cannot be replicated: the genesis of its policy".into(),
            ),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Notes".into(),
            doc_map: Some(json!({ "text": "hello" })),
            common: on("db0", Some(1)),
            ..Default::default()
        }
        .into(),
        GetRelationshipOperations {
            policy_id: Text::reference("p"),
            expected_data: json!({ "operations": [m::object(json!({ "Attested": true }))] }),
            common: on("db0", Some(1)),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions, &[ClientType::InProcess, ClientType::RustHttp]);
}

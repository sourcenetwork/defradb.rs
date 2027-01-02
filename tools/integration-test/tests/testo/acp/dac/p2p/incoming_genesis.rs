//! On Local ACP a receiving node registers every replicated genesis's signer
//! as owner (`defra.acp.local_incoming_genesis`). The host's genesis read
//! access opt-in only decides the initial reader.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator,
    DeleteDACActorRelationship, GenesisReadAccessSpec, GetCollections, NewNode, PushCommit,
    Request, SyncCounters, UpdateDoc, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::identity::{node_did, NODE_IDENTITY_BASE};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const OWNER: u64 = 1;
const FOREIGN: u64 = 3;
const READER: u64 = 4;
/// The receiver's node identity, and the client seed acting as it.
const RECEIVER: u64 = 1;
const AS_RECEIVER: u64 = NODE_IDENTITY_BASE + RECEIVER;

const POLICY: &str = r#"
name: test
description: a policy with a reader relation the owner manages
resources:
- name: users
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
  relations:
  - name: reader
    types:
    - actor
  - name: admin
    manages:
    - reader
    types:
    - actor
"#;

const WRITER_POLICY: &str = r#"
name: test
description: a policy with reader and writer relations
resources:
- name: users
  permissions:
  - name: read
    expr: reader
  - name: update
    expr: writer
  - name: delete
    expr: writer
  relations:
  - name: reader
    types:
    - actor
  - name: writer
    types:
    - actor
  - name: admin
    manages:
    - reader
    - writer
    types:
    - actor
"#;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn as_seed(node: &str, seed: Option<u64>) -> Common {
    Common {
        identity_seed: seed,
        ..on(node)
    }
}

/// A signing source and a receiving node with matching `policy` and a
/// `Users` collection on each.
fn pair(access: Option<Box<GenesisReadAccessSpec>>, policy_yaml: &str) -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![
        NewNode {
            node_identity_seed: Some(0),
            enable_signing: true,
            network: true,
            with_identity: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            node_identity_seed: Some(RECEIVER),
            network: true,
            with_identity: true,
            genesis_read_access: access,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ];
    for (node, policy) in [("db0", "policy0"), ("db1", "policy1")] {
        actions.extend([
            AddDACPolicy {
                policy: policy_yaml.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    capture: captures([(policy, "/policyID")]),
                    ..as_seed(node, Some(OWNER))
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from(r#"type Users @policy(id: ""#),
                    Text::reference(policy),
                    Text::from(
                        r#"", resource: "users") { name: String addressee: String @immutable }"#,
                    ),
                ]),
                common: on(node),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions
}

/// db0 signs, replicates to db1, and its owner adds one document `doc`
/// carrying `fields`; the case ends once db1 merged it. db1's host opts
/// `Users` in with `access`.
fn replicated(access: Option<Box<GenesisReadAccessSpec>>, fields: Value) -> Vec<Actions> {
    let mut actions = pair(access, POLICY);
    actions.extend([
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(fields),
            common: Common {
                capture: captures([("doc", "/docID")]),
                retry: true,
                ..as_seed("db0", Some(OWNER))
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            target_identity_node: Some("db1".into()),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                capture: captures([("head", "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("head")),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// What `seed` (or an anonymous request) reads of `Users` on db1.
fn reads(seed: Option<u64>, users: Value) -> Actions {
    Request {
        request: Text::from("query { Users { name } }"),
        expected_data: json!({ "Users": users }),
        common: as_seed("db1", seed),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        // Only the in-process client signs the owner's write with the
        // owner's own key, so only there does the genesis name the owner.
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_replica_of_a_collection_not_opted_in_is_owned_by_its_signer() {
    let mut actions = replicated(None, json!({ "name": "Alice" }));
    let alice = json!([{ "name": "Alice" }]);
    actions.extend([
        reads(Some(OWNER), alice),
        reads(Some(FOREIGN), json!([])),
        reads(None, json!([])),
        // Its history is protected too: a non-reader gets none of it.
        Request {
            request: Text::concat([
                "query { _commits(docID: \"".into(),
                Text::reference("doc"),
                "\") { cid } }".into(),
            ]),
            expected_data: json!({ "_commits": m::length(0) }),
            common: as_seed("db1", Some(FOREIGN)),
            ..Default::default()
        }
        .into(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_replica_checks_updates_against_its_owner_policy() {
    let mut actions = replicated(None, json!({ "name": "Alice" }));
    actions.extend([
        AddDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            target_identity_seed: Some(READER),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db1", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        reads(Some(READER), json!([{ "name": "Alice" }])),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "name": "Mallory" }),
            expected_error: Some("document not found or not authorized to access".into()),
            common: as_seed("db1", Some(READER)),
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "name": "Alicia" }),
            common: as_seed("db0", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                capture: captures([("updated", "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("updated")),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        reads(Some(OWNER), json!([{ "name": "Alicia" }])),
        reads(Some(FOREIGN), json!([])),
        reads(None, json!([])),
        Request {
            request: Text::from("query { Users { name } }"),
            expected_data: json!({ "Users": [{ "name": "Alicia" }] }),
            common: as_seed("db0", Some(OWNER)),
            ..Default::default()
        }
        .into(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A change `writer` signed reaches db1 ahead of its document's genesis, waits
/// without showing anything, and is tried again once the genesis arrives.
/// `counter` is the outcome db1 then records for it.
fn change_before_genesis(writer: u64, counter: &str) -> Vec<Actions> {
    let push = |update_seed, captured: Common| -> Actions {
        PushCommit {
            target: "db1".into(),
            collection_id: Text::reference("collection"),
            version_id: Text::reference("version"),
            fields: json!({ "name": "Alice" })
                .as_object()
                .cloned()
                .expect("an object"),
            owner_seed: Some(OWNER),
            update_seed,
            expected_data: json!({
                "peerID": m::nonempty_string(),
                "docID": m::doc_id(),
                "cid": m::cid(),
            }),
            common: captured,
            ..Default::default()
        }
        .into()
    };
    let counted = |name: &str| -> Actions {
        SyncCounters {
            at_least: [(name.to_owned(), 1)].into(),
            common: Common {
                eventually: Some(Eventually::default()),
                ..on("db1")
            },
            ..Default::default()
        }
        .into()
    };
    let mut actions = pair(None, WRITER_POLICY);
    actions.extend([
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: Common {
                capture: captures([
                    ("collection", "/collections/0/CollectionID"),
                    ("version", "/collections/0/VersionID"),
                ]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        push(
            Some(writer),
            Common {
                capture: captures([("doc", "/docID"), ("updateHead", "/cid")]),
                ..on("db1")
            },
        ),
        counted("pending_dags"),
        reads(Some(OWNER), json!([])),
        reads(Some(writer), json!([])),
        reads(None, json!([])),
        push(
            None,
            Common {
                capture: captures([("genesisHead", "/cid")]),
                ..on("db1")
            },
        ),
        counted(counter),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn an_update_that_arrives_before_its_genesis_waits_for_owner_registration() {
    let mut actions = change_before_genesis(OWNER, "pending_dag_terminal_merged");
    actions.extend([
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("updateHead")),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        reads(Some(OWNER), json!([{ "name": "Alice" }])),
        reads(Some(FOREIGN), json!([])),
    ]);
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_non_owner_update_that_arrives_before_its_genesis_is_refused_after_it() {
    let mut actions = change_before_genesis(FOREIGN, "pending_dag_terminal_quarantined");
    actions.extend([
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("genesisHead")),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        reads(Some(OWNER), json!([{ "name": "Alice" }])),
        reads(Some(FOREIGN), json!([])),
        Request {
            request: Text::concat([
                "query { _commits(docID: \"".into(),
                Text::reference("doc"),
                "\", filter: {fieldName: {_eq: \"_C\"}}) { cid } }".into(),
            ]),
            expected_data: json!({ "_commits": [{ "cid": Text::reference("genesisHead") }] }),
            common: as_seed("db1", Some(OWNER)),
            ..Default::default()
        }
        .into(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_replica_refuses_a_replicated_non_owner_update() {
    let mut actions = pair(None, WRITER_POLICY);
    actions.extend([
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Alice" })),
            common: Common {
                capture: captures([("doc", "/docID")]),
                ..as_seed("db0", Some(OWNER))
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                capture: captures([("head0", "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "writer".into(),
            target_identity_seed: Some(FOREIGN),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "name": "Mallory" }),
            common: as_seed("db0", Some(FOREIGN)),
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            target_identity_node: Some("db1".into()),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            replicator_completed: Some("db1".into()),
            millis: Some(30_000),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("head0")),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_least: [("pending_dag_terminal_quarantined".into(), 1)].into(),
            common: Common {
                eventually: Some(Eventually::default()),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        reads(Some(OWNER), json!([{ "name": "Alice" }])),
        reads(Some(FOREIGN), json!([])),
    ]);
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn an_unsigned_replica_is_refused_on_a_local_acp_node() {
    let actions: Vec<Actions> = vec![
        NewNode {
            node_identity_seed: Some(0),
            enable_signing: false,
            network: true,
            with_identity: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            node_identity_seed: Some(1),
            network: true,
            with_identity: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy0", "/policyID")]),
                ..as_seed("db0", Some(OWNER))
            },
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy1", "/policyID")]),
                ..as_seed("db1", Some(OWNER))
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy0"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy1"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Unsigned" })),
            common: Common {
                capture: captures([("unsigned", "/docID")]),
                ..as_seed("db0", Some(OWNER))
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("unsigned")),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("unsigned"),
            relation: "reader".into(),
            target_identity_node: Some("db1".into()),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            replicator_completed: Some("db1".into()),
            millis: Some(30_000),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_least: [("pending_dag_terminal_quarantined".into(), 1)].into(),
            common: Common {
                eventually: Some(Eventually::default()),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        reads(Some(OWNER), json!([])),
        reads(None, json!([])),
        Request {
            request: Text::concat([
                "query { _commits(docID: \"".into(),
                Text::reference("unsigned"),
                "\") { cid } }".into(),
            ]),
            expected_data: json!({ "_commits": m::length(0) }),
            common: as_seed("db1", Some(OWNER)),
            ..Default::default()
        }
        .into(),
    ];
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn an_addressed_replica_is_read_only_by_its_owner_and_the_addressed_node() {
    let mut actions = replicated(
        Some(Box::new(GenesisReadAccessSpec {
            collection: "Users".into(),
            addressed_by: Some("addressee".into()),
        })),
        json!({ "name": "Alice", "addressee": node_did(RECEIVER) }),
    );
    let alice = json!([{ "name": "Alice" }]);
    actions.extend([
        reads(Some(OWNER), alice.clone()),
        reads(Some(AS_RECEIVER), alice),
        reads(Some(FOREIGN), json!([])),
        reads(None, json!([])),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A public opt-in: db1 registers the signer and everyone reads the replica.
fn public_replica(fields: Value) -> Vec<Actions> {
    let mut actions = replicated(
        Some(Box::new(GenesisReadAccessSpec {
            collection: "Users".into(),
            addressed_by: None,
        })),
        fields,
    );
    let alice = json!([{ "name": "Alice" }]);
    actions.extend([
        reads(Some(OWNER), alice.clone()),
        reads(Some(FOREIGN), alice.clone()),
        reads(None, alice),
        DeleteDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            target_actor: Some("*".into()),
            expected_data: json!({ "recordFound": true }),
            common: as_seed("db1", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        reads(Some(FOREIGN), json!([])),
        reads(None, json!([])),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_public_replica_is_read_by_everyone() {
    run(
        integration_test::scenario_id!(),
        public_replica(json!({ "name": "Alice", "addressee": "anyone" })),
    );
}

/// A genesis that sets no `@immutable` field carries no Immutable block; the
/// public grant does not depend on one.
#[test]
#[mantra_macros::req_test("defra.acp.local_incoming_genesis")]
fn a_public_replica_without_an_immutable_field_is_read_by_everyone() {
    run(
        integration_test::scenario_id!(),
        public_replica(json!({ "name": "Alice" })),
    );
}

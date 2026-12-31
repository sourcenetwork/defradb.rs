//! The node API a node serves its peers (`defra.net.p2p_rpc`). Only an
//! embedding application calls a peer, so these run under the in-process
//! client.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddReplicator, ArmCommitFault, CallPeer, Close,
    CommitFault, DisableNAC, NewNode, PeerOperation, PeerStream, ReEnableNAC, ReadPeerStream,
    Request, Start, SubscribePeer, TxnBegin, TxnCommit,
};
use integration_test::m;
use integration_test::scenario::identity::NODE_IDENTITY_BASE;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

pub(super) const NAC_OFF: &str =
    "the node API is not served over P2P while node access control is off: \
                       enable node access control on this node or start it in development mode";
pub(super) const OWNER: u64 = 2;
pub(super) const STRANGER: u64 = 3;
/// The target's own identity.
const NODE: u64 = NODE_IDENTITY_BASE + 1;
pub(super) const READ: &str = "query { Users { name } }";
pub(super) const WRITE: &str = r#"mutation { add_Users(input: [{ name: "Ada" }]) { name } }"#;

pub(super) fn on(node: &str, identity: Option<u64>) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: identity,
        ..Default::default()
    }
}

/// Two nodes that call, and the one that serves them.
pub(super) fn nodes(development: bool) -> Vec<Actions> {
    nodes_with(development, NewNode::default())
}

/// [`nodes`], the rest of the target as `target` says.
pub(super) fn nodes_with(development: bool, target: NewNode) -> Vec<Actions> {
    let caller = |name: &str| {
        NewNode {
            network: true,
            common: on(name, None),
            ..Default::default()
        }
        .into()
    };
    vec![
        caller("caller"),
        caller("other"),
        NewNode {
            network: true,
            node_identity_seed: Some(1),
            enable_signing: true,
            development: Some(development),
            common: on("target", None),
            ..target
        }
        .into(),
    ]
}

/// The target, started again with node access control on for [`OWNER`].
pub(super) fn enable_nac() -> Vec<Actions> {
    vec![
        Close {
            keep_data: true,
            common: on("target", None),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            node_identity_seed: Some(1),
            common: on("target", Some(OWNER)),
            ..Default::default()
        }
        .into(),
    ]
}

pub(super) fn add_users(author: Option<u64>) -> Actions {
    AddCollection {
        sdl: "type Users { name: String }".into(),
        common: on("target", author),
        ..Default::default()
    }
    .into()
}

pub(super) fn ask(identity: Option<u64>, operation: PeerOperation) -> CallPeer {
    CallPeer {
        target: "target".into(),
        operation,
        common: on("caller", identity),
        ..Default::default()
    }
}

pub(super) fn request(identity: Option<u64>, query: &str, data: Value) -> Actions {
    CallPeer {
        expected_data: data,
        ..ask(identity, PeerOperation::Request(query.into()))
    }
    .into()
}

pub(super) fn refused(call: CallPeer, error: &str) -> Actions {
    CallPeer {
        expected_error: Some(error.into()),
        ..call
    }
    .into()
}

/// Every kind of operation, from everyone, refused the same way.
fn all_refused() -> Vec<Actions> {
    let mut steps = Vec::new();
    for identity in [None, Some(STRANGER), Some(OWNER), Some(NODE)] {
        for operation in [
            PeerOperation::Request(READ.into()),
            PeerOperation::Request(WRITE.into()),
            PeerOperation::Request("query { __schema { queryType { name } } }".into()),
            PeerOperation::SignedRequest(WRITE.into()),
            PeerOperation::Begin,
        ] {
            steps.push(refused(ask(identity, operation), NAC_OFF));
        }
    }
    steps
}

/// What the target holds, read on the target itself.
pub(super) fn holds(reader: Option<u64>, query: &str, data: Value) -> Actions {
    Request {
        request: query.into(),
        expected_data: data,
        common: on("target", reader),
        ..Default::default()
    }
    .into()
}

pub(super) fn users(names: &[&str]) -> Value {
    let users: Vec<Value> = names.iter().map(|name| json!({ "name": name })).collect();
    json!({ "Users": users })
}

pub(super) fn run(steps: Vec<Vec<Actions>>) {
    let mut case = TestCase::from_actions(steps.into_iter().flatten().collect());
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
fn a_node_that_never_set_up_access_control_serves_no_peer() {
    run(vec![
        nodes(false),
        vec![add_users(None)],
        all_refused(),
        vec![holds(None, READ, users(&[]))],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
fn disabling_access_control_stops_serving_its_owner_too_until_it_is_on_again() {
    run(vec![
        nodes(false),
        enable_nac(),
        vec![
            add_users(Some(OWNER)),
            request(Some(OWNER), READ, users(&[])),
            DisableNAC {
                common: on("target", Some(OWNER)),
                ..Default::default()
            }
            .into(),
        ],
        all_refused(),
        vec![
            holds(Some(OWNER), READ, users(&[])),
            ReEnableNAC {
                common: on("target", Some(OWNER)),
                ..Default::default()
            }
            .into(),
            request(Some(OWNER), READ, users(&[])),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving.turns_on")]
fn access_control_decides_what_a_peer_may_do() {
    const MAY_NOT_READ: &str = "not authorized to perform operation";
    run(vec![
        nodes(false),
        enable_nac(),
        vec![
            add_users(Some(OWNER)),
            request(
                Some(OWNER),
                WRITE,
                json!({ "add_Users": [{ "name": "Ada" }] }),
            ),
            request(Some(OWNER), READ, users(&["Ada"])),
            request(Some(NODE), READ, users(&["Ada"])),
            refused(
                ask(Some(STRANGER), PeerOperation::Request(READ.into())),
                MAY_NOT_READ,
            ),
            refused(
                ask(Some(STRANGER), PeerOperation::Request(WRITE.into())),
                MAY_NOT_READ,
            ),
            holds(Some(OWNER), READ, users(&["Ada"])),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.identity.anonymous")]
fn a_call_without_a_token_never_acts_as_the_node() {
    run(vec![
        nodes(false),
        enable_nac(),
        vec![
            add_users(Some(OWNER)),
            refused(
                ask(None, PeerOperation::Request(READ.into())),
                "not authorized to perform operation",
            ),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving.development")]
fn a_development_node_without_access_control_serves_every_peer() {
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            request(
                Some(STRANGER),
                WRITE,
                json!({ "add_Users": [{ "name": "Ada" }] }),
            ),
            request(None, READ, users(&["Ada"])),
            holds(None, READ, users(&["Ada"])),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.identity")]
fn a_token_made_for_another_node_is_refused() {
    run(vec![
        nodes(false),
        enable_nac(),
        vec![
            add_users(Some(OWNER)),
            refused(
                CallPeer {
                    token_for: Some("other".into()),
                    ..ask(Some(OWNER), PeerOperation::Request(WRITE.into()))
                },
                "auth token audience does not match the request host",
            ),
            holds(Some(OWNER), READ, users(&[])),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.signing")]
fn a_signing_node_signs_no_peers_write() {
    const SIGNATURES: &str = "query { _commits(depth: 1) { signature { identity } } }";
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            refused(
                ask(Some(STRANGER), PeerOperation::SignedRequest(WRITE.into())),
                "the node does not sign writes received over P2P: sign with your own identity",
            ),
            holds(None, READ, users(&[])),
            request(
                Some(STRANGER),
                WRITE,
                json!({ "add_Users": [{ "name": "Ada" }] }),
            ),
            holds(
                None,
                SIGNATURES,
                json!({ "_commits": [{ "signature": null }, { "signature": null }] }),
            ),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
fn a_peer_uses_only_the_transactions_it_opened() {
    const NOT_FOUND: &str = "transaction not found";
    let in_txn = |identity, operation| CallPeer {
        txn: Some(0),
        ..ask(identity, operation)
    };
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            ask(Some(OWNER), PeerOperation::Begin).into(),
            CallPeer {
                expected_data: json!({ "add_Users": [{ "name": "Ada" }] }),
                ..in_txn(Some(OWNER), PeerOperation::Request(WRITE.into()))
            }
            .into(),
            request(Some(OWNER), READ, users(&[])),
        ],
        [None, Some(STRANGER)]
            .into_iter()
            .flat_map(|identity| {
                [
                    refused(
                        in_txn(identity, PeerOperation::Request(READ.into())),
                        NOT_FOUND,
                    ),
                    refused(in_txn(identity, PeerOperation::Commit), NOT_FOUND),
                    refused(in_txn(identity, PeerOperation::Discard), NOT_FOUND),
                    CallPeer {
                        expected_data: json!({ "outcome": "unknown" }),
                        ..in_txn(identity, PeerOperation::Outcome)
                    }
                    .into(),
                ]
            })
            .collect(),
        vec![
            // The same identity from another peer.
            CallPeer {
                expected_data: json!({ "outcome": "open" }),
                common: on("other", Some(OWNER)),
                ..in_txn(Some(OWNER), PeerOperation::Outcome)
            }
            .into(),
            CallPeer {
                common: on("other", Some(OWNER)),
                ..in_txn(Some(OWNER), PeerOperation::Commit)
            }
            .into(),
            holds(None, READ, users(&["Ada"])),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
fn a_transaction_opened_on_the_node_is_out_of_its_owners_reach_over_p2p() {
    let in_txn = |operation| CallPeer {
        txn: Some(0),
        ..ask(Some(OWNER), operation)
    };
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            TxnBegin {
                common: on("target", Some(OWNER)),
                ..Default::default()
            }
            .into(),
            refused(
                in_txn(PeerOperation::Request(READ.into())),
                "transaction not found",
            ),
            refused(in_txn(PeerOperation::Discard), "transaction not found"),
            TxnCommit {
                common: on("target", Some(OWNER)),
                ..Default::default()
            }
            .into(),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.message_size")]
fn a_result_larger_than_a_message_arrives_whole() {
    let name = "x".repeat(6 * 1024 * 1024);
    let write = format!(r#"mutation {{ add_Users(input: [{{ name: "{name}" }}]) {{ name }} }}"#);
    let read = "query { a: Users { name } b: Users { name } c: Users { name } }";
    let one = json!([{ "name": name }]);
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            request(None, &write, json!({ "add_Users": one })),
            request(None, read, json!({ "a": one, "b": one, "c": one })),
            refused(
                ask(
                    None,
                    PeerOperation::Request(format!("# {}", "x".repeat(16 * 1024 * 1024))),
                ),
                "P2P RPC message too large: 16777",
            ),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn an_operation_fails_as_it_does_over_http() {
    let refused_with = |call: CallPeer, error: &str, refusal: Value| {
        refused(
            CallPeer {
                expected_refusal: refusal,
                ..call
            },
            error,
        )
    };
    let in_txn = |txn, operation| CallPeer {
        txn: Some(txn),
        ..ask(None, operation)
    };
    let rename = |name: &str| {
        let write = format!(
            r#"mutation {{ update_Users(filter: {{}}, input: {{ name: "{name}" }}) {{ name }} }}"#
        );
        PeerOperation::Request(write)
    };
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            refused(
                ask(
                    None,
                    PeerOperation::Request("query { Users { nope } }".into()),
                ),
                "Cannot query field \"nope\" on type \"Users\"",
            ),
            refused_with(
                ask(
                    None,
                    PeerOperation::Request("subscription { Users { name } }".into()),
                ),
                "invalid subscription transport",
                json!({ "status": 406, "code": null, "outcome": null }),
            ),
            request(None, WRITE, json!({ "add_Users": [{ "name": "Ada" }] })),
            ask(None, PeerOperation::Begin).into(),
            ask(None, PeerOperation::Begin).into(),
            changes(in_txn(0, rename("Grace")), "Grace"),
            changes(in_txn(1, rename("Edsger")), "Edsger"),
            in_txn(0, PeerOperation::Commit).into(),
            refused_with(
                in_txn(1, PeerOperation::Commit),
                "transaction conflict. Please retry",
                json!({ "status": 409, "code": null, "outcome": "aborted" }),
            ),
            refused_with(
                in_txn(1, PeerOperation::Discard),
                "transaction not found",
                json!({ "status": 404, "code": null, "outcome": null }),
            ),
            holds(None, READ, users(&["Grace"])),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn a_commit_a_full_disk_stops_keeps_its_code() {
    let in_txn = |operation| CallPeer {
        txn: Some(0),
        ..ask(None, operation)
    };
    run(vec![
        nodes_with(
            true,
            NewNode {
                commit_fault: true,
                ..Default::default()
            },
        ),
        vec![
            add_users(None),
            ask(None, PeerOperation::Begin).into(),
            CallPeer {
                expected_data: json!({ "add_Users": [{ "name": "Ada" }] }),
                ..in_txn(PeerOperation::Request(WRITE.into()))
            }
            .into(),
            ArmCommitFault {
                fault: CommitFault::StorageFull,
                common: on("target", None),
                ..Default::default()
            }
            .into(),
            refused(
                CallPeer {
                    expected_refusal: json!({
                        "status": 507,
                        "code": "STORAGE_FULL",
                        // This commit's own write failed: indeterminate. A
                        // write before it did, and the store refused the
                        // commit before it wrote anything: aborted.
                        "outcome": ["indeterminate", "aborted"],
                    }),
                    ..in_txn(PeerOperation::Commit)
                },
                "injected full storage",
            ),
        ],
    ]);
}

fn changes(call: CallPeer, name: &str) -> Actions {
    CallPeer {
        expected_data: json!({ "update_Users": [{ "name": name }] }),
        ..call
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions.bounded")]
fn a_peer_opens_thirty_two_transactions_whoever_it_acts_as() {
    const FULL: &str = "too many open transactions over P2P: at most 32 per peer and 1024 in all";
    let begin = |identity| ask(identity, PeerOperation::Begin);
    run(vec![
        nodes(true),
        (0..32)
            .map(|n| begin([None, Some(OWNER), Some(STRANGER)][n % 3]).into())
            .collect(),
        vec![
            refused(begin(None), FULL),
            refused(begin(Some(OWNER)), FULL),
            CallPeer {
                common: on("other", None),
                ..begin(None)
            }
            .into(),
            CallPeer {
                txn: Some(0),
                ..ask(None, PeerOperation::Discard)
            }
            .into(),
            begin(Some(STRANGER)).into(),
            refused(begin(None), FULL),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_write_whose_answer_is_lost_is_not_sent_again() {
    run(vec![
        nodes_with(
            true,
            NewNode {
                // A directory of its own, so its data is there after a restart.
                database_dir: Some(String::new()),
                ..Default::default()
            },
        ),
        vec![
            add_users(None),
            request(None, WRITE, json!({ "add_Users": [{ "name": "Ada" }] })),
            Close {
                keep_data: true,
                common: on("target", None),
                ..Default::default()
            }
            .into(),
            refused(
                ask(None, PeerOperation::Request(WRITE.into())),
                "could not reach peer ",
            ),
            Start {
                node_identity_seed: Some(1),
                common: on("target", None),
                ..Default::default()
            }
            .into(),
            holds(None, READ, users(&["Ada"])),
        ],
    ]);
}

/// Every block of such a node is signed, and nothing signs a peer's.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.signing")]
fn a_node_in_vera_mode_takes_no_unsigned_write_from_a_peer() {
    run(vec![
        vec![NewNode {
            is_document_acp_test: true,
            common: on("service", None),
            ..Default::default()
        }
        .into()],
        nodes(true),
        vec![
            add_users(None),
            refused(
                ask(Some(STRANGER), PeerOperation::Request(WRITE.into())),
                "this node is in Vera mode and signs every block it writes: sign with your own \
                 identity",
            ),
            request(Some(STRANGER), READ, users(&[])),
        ],
    ]);
}

/// Opens `stream` on the target as `identity`, kept as `name`.
pub(super) fn open(identity: Option<u64>, name: &str, stream: PeerStream) -> SubscribePeer {
    SubscribePeer {
        target: "target".into(),
        name: name.into(),
        stream,
        common: on("caller", identity),
        ..Default::default()
    }
}

pub(super) fn subscribe(identity: Option<u64>, name: &str) -> Actions {
    let query = "subscription { Users { name } }".to_owned();
    open(identity, name, PeerStream::Subscription(query)).into()
}

/// Reads `items` of the stream `name`, in order.
pub(super) fn read(name: &str, items: Vec<Value>) -> Actions {
    ReadPeerStream {
        name: name.into(),
        count: items.len(),
        expected_data: json!({ "items": items, "complete": false }),
        common: on("caller", None),
        ..Default::default()
    }
    .into()
}

fn write_user(name: &str) -> Actions {
    Request {
        request: format!(r#"mutation {{ add_Users(input: [{{ name: "{name}" }}]) {{ name }} }}"#)
            .into(),
        common: on("target", None),
        ..Default::default()
    }
    .into()
}

pub(super) fn result(name: &str) -> Value {
    json!({ "data": { "Users": [{ "name": name }] } })
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription")]
fn a_subscription_delivers_each_change_in_commit_order_with_the_content_of_http() {
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            subscribe(Some(STRANGER), "users"),
            write_user("Ada"),
            write_user("Grace"),
            write_user("Edsger"),
            read(
                "users",
                vec![result("Ada"), result("Grace"), result("Edsger")],
            ),
            write_user("Barbara"),
            read("users", vec![result("Barbara")]),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription")]
fn the_event_stream_delivers_updates_and_nothing_a_filter_leaves_out() {
    let update = json!({
        "name": "update",
        "data": {
            "doc_id": m::doc_id(),
            "cid": m::cid(),
            "collection_id": m::nonempty_string(),
            "block": m::nonempty_string(),
        },
    });
    let completed = json!({
        "name": "replicator-completed",
        "data": {
            "collections": ["Users"],
            "error": null,
            "peer_id": m::nonempty_string(),
            "skipped": false,
        },
    });
    run(vec![
        nodes(true),
        vec![
            add_users(None),
            open(None, "events", PeerStream::Events(Some("update".into()))).into(),
            open(None, "all", PeerStream::Events(None)).into(),
            // An event the filter leaves out, while the filtered stream is open.
            AddReplicator {
                target: "other".into(),
                common: on("target", None),
                ..Default::default()
            }
            .into(),
            read("all", vec![completed]),
            write_user("Ada"),
            read("all", vec![update.clone()]),
            read("events", vec![update]),
            refused_open(
                None,
                PeerStream::Events(Some("nope".into())),
                "unsupported event filter: nope",
            ),
        ],
    ]);
}

pub(super) fn refused_open(identity: Option<u64>, stream: PeerStream, error: &str) -> Actions {
    SubscribePeer {
        expected_error: Some(error.into()),
        ..open(identity, "refused", stream)
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_subscription_is_refused_while_access_control_is_off() {
    let mut steps = vec![add_users(None)];
    for identity in [None, Some(STRANGER), Some(OWNER)] {
        steps.push(refused_open(
            identity,
            PeerStream::Subscription("subscription { Users { name } }".into()),
            NAC_OFF,
        ));
        steps.push(refused_open(identity, PeerStream::Events(None), NAC_OFF));
    }
    run(vec![nodes(false), steps]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_subscription_ends_when_access_control_is_disabled() {
    run(vec![
        nodes(false),
        enable_nac(),
        vec![
            add_users(Some(OWNER)),
            subscribe(Some(OWNER), "users"),
            open(Some(OWNER), "events", PeerStream::Events(None)).into(),
            DisableNAC {
                common: on("target", Some(OWNER)),
                ..Default::default()
            }
            .into(),
            // No document changed: the end is the news of NAC alone.
            ReadPeerStream {
                name: "users".into(),
                until_end: true,
                expected_error: Some(NAC_OFF.into()),
                common: on("caller", None),
                ..Default::default()
            }
            .into(),
            ReadPeerStream {
                name: "events".into(),
                until_end: true,
                expected_error: Some(NAC_OFF.into()),
                common: on("caller", None),
                ..Default::default()
            }
            .into(),
            refused_open(Some(OWNER), PeerStream::Events(None), NAC_OFF),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_reader_without_access_to_a_document_gets_nothing_about_it() {
    const POLICY: &str = r#"
description: a test policy which marks a collection in a database as a resource
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;
    const AUTHOR: u64 = 1;
    let user = |name: &str, author: u64, id: &str| -> Actions {
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": name })),
            common: Common {
                retry: true,
                capture: captures([(id, "/docID")]),
                ..on("target", Some(author))
            },
            ..Default::default()
        }
        .into()
    };
    run(vec![
        nodes(true),
        vec![
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    capture: captures([("policy0", "/policyID")]),
                    ..on("target", Some(AUTHOR))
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
                common: on("target", None),
                ..Default::default()
            }
            .into(),
            subscribe(Some(STRANGER), "users"),
            open(
                Some(STRANGER),
                "events",
                PeerStream::Events(Some("update".into())),
            )
            .into(),
            // The reader may not see the first; its own comes after it, so a
            // leak would come first.
            user("Hidden", AUTHOR, "hidden"),
            user("Mine", STRANGER, "mine"),
            read("users", vec![result("Mine")]),
            ReadPeerStream {
                name: "events".into(),
                count: 1,
                expected_data: json!({
                    "items": [{ "name": "update", "data": {
                        "doc_id": m::r("mine"),
                        "cid": m::cid(),
                        "collection_id": m::nonempty_string(),
                        "block": m::nonempty_string(),
                    } }],
                    "complete": false,
                }),
                common: on("caller", None),
                ..Default::default()
            }
            .into(),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
fn a_peer_holds_sixteen_streams_and_can_still_call() {
    let events = |n: usize| -> Actions {
        open(None, &format!("events {n}"), PeerStream::Events(None)).into()
    };
    run(vec![
        nodes(true),
        (0..16).map(events).collect(),
        vec![
            add_users(None),
            refused_open(
                None,
                PeerStream::Events(None),
                " is busy: too many open requests",
            ),
            request(None, READ, users(&[])),
            SubscribePeer {
                common: on("other", None),
                ..open(None, "of the other peer", PeerStream::Events(None))
            }
            .into(),
        ],
    ]);
}

//! What an operator bounds of the node API a peer uses over P2P
//! (`defra.net.p2p_rpc.limits.settings`): each limit set below its default is
//! the limit a peer meets, and a limit a node cannot run fails its start.

use defra_p2p_adapter::rpc::frame::Operation;
use integration_test::actions::{
    Actions, CallPeer, NewNode, PeerOperation, PeerStream, RpcLimitsSpec, SubscribePeer,
};
use integration_test::nodes::ProcessBinary;
use serde_json::json;

use super::p2p_rpc::{
    add_users, ask, holds, nodes_with, on, open, refused, refused_open, request, run, users,
};

const READ: &str = "query { Users { name } }";

fn limited(limits: RpcLimitsSpec) -> Vec<Actions> {
    nodes_with(
        true,
        NewNode {
            rpc_limits: Some(Box::new(limits)),
            ..Default::default()
        },
    )
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
fn a_peer_holds_the_streams_the_operator_allows_and_can_still_call() {
    let events = |n: usize| -> Actions {
        open(None, &format!("events {n}"), PeerStream::Events(None)).into()
    };
    run(vec![
        limited(RpcLimitsSpec {
            streams_per_peer: Some(3),
            ..Default::default()
        }),
        (0..3).map(events).collect(),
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

#[test]
#[mantra_macros::req_test(
    "defra.net.p2p_rpc.limits.settings",
    "defra.net.p2p_rpc.transactions.bounded"
)]
fn a_peer_opens_the_transactions_the_operator_allows_and_the_text_says_how_many() {
    const FULL: &str = "too many open transactions over P2P: at most 5 per peer and 1024 in all";
    let begin = |identity| ask(identity, PeerOperation::Begin);
    run(vec![
        limited(RpcLimitsSpec {
            transactions_per_peer: Some(5),
            ..Default::default()
        }),
        (0..5).map(|_| begin(None).into()).collect(),
        vec![
            refused(begin(None), FULL),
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
            begin(None).into(),
            refused(begin(None), FULL),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.list")]
fn a_list_past_the_operators_limit_is_refused_before_anything_runs() {
    const PAST: &str = "a list of 4 items is past the limit of 3 items a call may list \
                        (net.p2p_rpc_max_list_items)";
    let delete = |names: &[&str]| CallPeer {
        expected_refusal: json!({ "status": 400, "outcome": "aborted" }),
        ..ask(
            None,
            PeerOperation::Api(Box::new(Operation::DeleteCollections {
                names: names.iter().map(|name| (*name).to_owned()).collect(),
                active_only: false,
            })),
        )
    };
    run(vec![
        limited(RpcLimitsSpec {
            max_list_items: Some(3),
            ..Default::default()
        }),
        vec![
            add_users(None),
            refused(delete(&["Users", "Users", "Users", "Users"]), PAST),
            // The collection is still there, so nothing of the call ran.
            holds(None, READ, users(&[])),
            // A list at the limit is let through to the core, which answers it.
            refused(
                ask(
                    None,
                    PeerOperation::Api(Box::new(Operation::PurgeDocuments {
                        name: "Users".into(),
                        doc_ids: vec!["not a document".into(); 3],
                    })),
                ),
                "malformed document ID",
            ),
        ],
    ]);
}

/// The target is `defradb start` in a process of its own, so the flags go
/// through the CLI's configuration and its P2P setup into the node.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.rpc_limits")]
fn a_defradb_start_node_enforces_the_limits_its_flags_set() {
    const FULL: &str = "too many open transactions over P2P: at most 2 per peer and 1024 in all";
    const PAST: &str = "a list of 3 items is past the limit of 2 items a call may list \
                        (net.p2p_rpc_max_list_items)";
    let begin = || ask(None, PeerOperation::Begin);
    run(vec![
        vec![
            NewNode {
                network: true,
                common: on("caller", None),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                process: Some(ProcessBinary::Rust),
                development: Some(true),
                start_args: [
                    "--p2p-rpc-max-transactions-per-peer",
                    "2",
                    "--p2p-rpc-max-list-items",
                    "2",
                ]
                .map(Into::into)
                .to_vec(),
                common: on("target", None),
                ..Default::default()
            }
            .into(),
        ],
        vec![
            begin().into(),
            begin().into(),
            refused(begin(), FULL),
            refused(
                CallPeer {
                    expected_refusal: json!({ "status": 400, "outcome": "aborted" }),
                    ..ask(
                        None,
                        PeerOperation::Api(Box::new(Operation::DeleteCollections {
                            names: vec!["A".into(), "B".into(), "C".into()],
                            active_only: false,
                        })),
                    )
                },
                PAST,
            ),
        ],
    ]);
}

/// The target runs in the test's own process, and takes from its flags what
/// `defradb start` would.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.rpc_limits")]
fn an_embedded_node_enforces_the_limits_its_start_args_set() {
    const PAST: &str = "a list of 3 items is past the limit of 2 items a call may list \
                        (net.p2p_rpc_max_list_items)";
    run(vec![
        vec![
            NewNode {
                network: true,
                common: on("caller", None),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                development: Some(true),
                start_args: ["--p2p-rpc-max-list-items", "2"].map(Into::into).to_vec(),
                common: on("target", None),
                ..Default::default()
            }
            .into(),
        ],
        vec![refused(
            CallPeer {
                expected_refusal: json!({ "status": 400, "outcome": "aborted" }),
                ..ask(
                    None,
                    PeerOperation::Api(Box::new(Operation::DeleteCollections {
                        names: vec!["A".into(), "B".into(), "C".into()],
                        active_only: false,
                    })),
                )
            },
            PAST,
        )],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
fn a_node_with_a_limit_it_cannot_run_does_not_start() {
    for (limits, error) in [
        (
            RpcLimitsSpec {
                calls_per_peer: Some(0),
                ..Default::default()
            },
            "p2p_rpc_max_calls_per_peer is 0: it must be at least 1",
        ),
        (
            RpcLimitsSpec {
                backups_per_peer: Some(9),
                ..Default::default()
            },
            "p2p_rpc_max_backups_per_peer is 9, above the 8 backups all peers together may have at once",
        ),
    ] {
        run(vec![nodes_with(
            true,
            NewNode {
                rpc_limits: Some(Box::new(limits)),
                expected_error: Some(error.into()),
                ..Default::default()
            },
        )]);
    }
}

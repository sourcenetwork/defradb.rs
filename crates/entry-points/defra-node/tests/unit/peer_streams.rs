//! Subscriptions and the event stream over P2P, below the client. Every wait
//! has a deadline and none sleeps; no stream here waits for a document change.

use std::time::Duration;

use super::*;
use acp::nac::NodePermission;
use crypto::Key as _;
use defra_p2p_adapter::rpc::frame::{Call, Failure, Operation, Reply};
use defra_p2p_adapter::rpc::{CallError, Item, RpcClient, RpcSubscription, StreamOperation};
use defra_pinc::DefraProtocol;
use identity::{Identity as _, RawIdentity};

const NOT_SERVED: &str = "the node API is not served over P2P while node access control is off: \
                          enable node access control on this node or start it in development mode";
const DEADLINE: Duration = Duration::from_secs(30);

/// The identity that owns a target and calls it.
pub(super) struct Owner {
    pub(super) did: String,
    identity: RawIdentity,
}

/// A fresh key the target acts as, owns node access control with, and signs
/// tokens with.
pub(super) fn owner() -> Owner {
    let key = crypto::generate_ed25519().unwrap();
    let identity = RawIdentity::from_ed25519(key.clone()).unwrap();
    let did = identity.did().unwrap().to_string();
    let public = identity.public_key_bytes();
    defra_core::signing::store_identity(
        &did,
        defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::Ed25519,
            private_key_bytes: key.raw().to_vec(),
            public_key_hex: hex::encode(&public),
            public_key_bytes: public,
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .unwrap();
    Owner { did, identity }
}

impl Owner {
    /// A token that names `target` and lasts `seconds`.
    pub(super) fn token(&self, target: &str, seconds: u64) -> String {
        let (peer, _) = defra_pinc::parse_public_peer_addr(target).unwrap();
        let token = identity::new_token(
            &self.identity,
            Duration::from_secs(seconds),
            Some(peer.to_string()),
            None,
        )
        .unwrap();
        String::from_utf8(token).unwrap()
    }

    /// The key the identity signs with, which is the key of its DID.
    pub(super) fn signing(&self) -> defra_core::signing::SigningConfig {
        let public = self.identity.public_key_bytes();
        defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::Ed25519,
            private_key_bytes: self.identity.private_key_bytes(),
            public_key_hex: hex::encode(&public),
            public_key_bytes: public,
            remote_signer: None,
            signing_authorization: None,
        }
    }

    pub(super) fn caller(&self) -> db::NacCaller {
        db::NacCaller {
            identity: Some(identity::Did::new(self.did.clone()).unwrap()),
            ..Default::default()
        }
    }
}

/// A target that serves under node access control, owned by `owner`.
pub(super) async fn target(owner: &Owner) -> Node {
    Node::builder()
        .with_node_identity_did(&owner.did)
        .with_node_acp_owner(&owner.did)
        .with_pinc(test_p2p_config())
        .build()
        .await
        .unwrap()
}

pub(super) async fn plain(development: bool) -> Node {
    Node::builder()
        .with_development(development)
        .with_pinc(test_p2p_config())
        .build()
        .await
        .unwrap()
}

pub(super) async fn within<T>(
    waiting_for: &str,
    future: impl std::future::Future<Output = T>,
) -> T {
    edge::testing::edge()
        .timeout(DEADLINE, future)
        .await
        .unwrap_or_else(|_| panic!("never saw: {waiting_for}"))
}

/// The failure a stream ends with, then its end.
async fn ends_with(mut stream: RpcSubscription, failure: Failure) {
    let ended = within("the stream's end", stream.next()).await;
    match ended {
        Some(Err(CallError::Refused(found))) => assert_eq!(found, failure),
        other => panic!("the stream ended with {other:?}"),
    }
    assert!(within("the end after the error", stream.next())
        .await
        .is_none());
}

pub(super) fn refused(error: CallError) -> Failure {
    match error {
        CallError::Refused(failure) => failure,
        other => panic!("answered {other:?}"),
    }
}

pub(super) fn nac_off() -> Failure {
    Failure::new(403, NOT_SERVED)
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_quiet_stream_ends_when_its_token_expires() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let owner = owner();
            let (target, caller) = (target(&owner).await, plain(true).await);
            target
                .add_collection("type Users { name: String }")
                .await
                .unwrap();
            let address = wait_for_listen_addr(&target).await;
            let client = caller
                .peer_client(&address, Some(owner.token(&address, 4)))
                .unwrap();
            let events = client.events(None).await.unwrap();
            ends_with(events, Failure::new(403, "auth token has expired")).await;
            let subscription = client
                .subscribe(query::QueryRequest::new("subscription { Users { name } }"))
                .await;
            assert_eq!(
                refused(subscription.err().expect("an expired token opens nothing")).status,
                403
            );
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn a_quiet_stream_ends_when_access_control_is_disabled_or_off_and_on_again() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let owner = owner();
            let (target, caller) = (target(&owner).await, plain(true).await);
            let address = wait_for_listen_addr(&target).await;
            let client = caller
                .peer_client(&address, Some(owner.token(&address, 600)))
                .unwrap();
            let refusal = Failure::new(403, defra_core::P2P_API_REFUSED);
            let nac = target.nac_manager();

            let disabled = client.events(None).await.unwrap();
            nac.disable_as(&owner.caller()).await.unwrap();
            ends_with(disabled, refusal.clone()).await;
            assert_eq!(
                refused(client.events(None).await.err().unwrap()),
                refusal,
                "a stream opened while it is off is refused at once"
            );

            nac.re_enable_as(&owner.caller()).await.unwrap();
            let again = client.events(None).await.unwrap();
            nac.disable_as(&owner.caller()).await.unwrap();
            nac.re_enable_as(&owner.caller()).await.unwrap();
            ends_with(again, refusal).await;

            client.events(None).await.unwrap();
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
fn a_stream_is_refused_while_access_control_is_off() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (plain(false).await, plain(true).await);
            let address = wait_for_listen_addr(&target).await;
            let client = caller.peer_client(&address, None).unwrap();
            let refusals = [
                client.events(None).await.err().unwrap(),
                client
                    .subscribe(query::QueryRequest::new("subscription { __typename }"))
                    .await
                    .err()
                    .unwrap(),
            ];
            for refusal in refusals {
                assert_eq!(refused(refusal), nac_off());
            }
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits")]
fn leaving_a_stream_frees_its_place_and_calls_have_their_own() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (plain(true).await, plain(true).await);
            let address = wait_for_listen_addr(&target).await;
            let client = caller.peer_client(&address, None).unwrap();
            let mut open = Vec::new();
            for _ in 0..16 {
                open.push(client.events(None).await.unwrap());
            }
            let refused = telemetry::p2p_rpc_streams_refused_count();
            assert!(
                matches!(client.events(None).await, Err(CallError::Busy { .. })),
                "a peer holds 16 streams"
            );
            assert!(telemetry::p2p_rpc_streams_refused_count() > refused);
            client.begin_transaction(true).await.unwrap();

            open.pop();
            within("the place of the stream that left", async {
                loop {
                    match client.events(None).await {
                        Ok(stream) => break open.push(stream),
                        Err(CallError::Busy { .. }) => continue,
                        Err(other) => panic!("{other:?}"),
                    }
                }
            })
            .await;
            drop(open);
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

/// Sends `body` on `protocol` and reads the first reply.
async fn send(from: &Node, to: &str, protocol: DefraProtocol, body: Vec<u8>) -> Reply {
    let (_send, mut recv) = open(from, to, protocol, body).await;
    reply(&mut recv).await
}

async fn open(
    from: &Node,
    to: &str,
    protocol: DefraProtocol,
    body: Vec<u8>,
) -> (
    defra_pinc::ProtocolSendStream,
    defra_pinc::ProtocolRecvStream,
) {
    let (peer, addrs) = defra_pinc::parse_public_peer_addr(to).unwrap();
    let transport = from.p2p_system().unwrap().pinc_transport().unwrap().clone();
    transport
        .open_defra_stream(&peer, addrs, protocol, body)
        .await
        .unwrap()
}

async fn reply(recv: &mut defra_pinc::ProtocolRecvStream) -> Reply {
    let mut length = [0u8; 4];
    within("a reply", recv.read_exact(&mut length))
        .await
        .unwrap();
    let mut body = vec![0u8; u32::from_be_bytes(length) as usize];
    within("the body", recv.read_exact(&mut body))
        .await
        .unwrap();
    defra_core::cbor::from_slice(&body).unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription")]
fn a_stream_that_ends_with_an_error_still_says_it_is_complete() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let owner = owner();
            let (target, caller) = (target(&owner).await, plain(true).await);
            let address = wait_for_listen_addr(&target).await;
            let call = defra_core::cbor::to_vec(&Call {
                version: 1,
                token: Some(owner.token(&address, 600)),
                txn: None,
                operation: StreamOperation::Events { event: None },
            })
            .unwrap();
            let (_send, mut recv) = open(&caller, &address, DefraProtocol::RpcStream, call).await;
            assert_eq!(reply(&mut recv).await, Reply::Ready);
            target
                .nac_manager()
                .disable_as(&owner.caller())
                .await
                .unwrap();
            assert_eq!(
                reply(&mut recv).await,
                Reply::Error(Failure::new(403, defra_core::P2P_API_REFUSED))
            );
            assert_eq!(reply(&mut recv).await, Reply::Complete);
            let rest = within("the stream's end", recv.read_to_end(0)).await;
            assert!(rest.unwrap().is_empty());
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription")]
fn a_subscription_whose_query_is_invalid_is_refused_with_its_reason() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (plain(true).await, plain(true).await);
            target
                .add_collection("type Users { name: String }")
                .await
                .unwrap();
            let address = wait_for_listen_addr(&target).await;
            let client = caller.peer_client(&address, None).unwrap();
            let filter = r#"{ Users(filter: { nope: { _eq: 1 } }) { name } }"#;
            let asked = target.execute(&format!("query {filter}")).await;
            let refusal = client
                .subscribe(query::QueryRequest::new(format!("subscription {filter}")))
                .await;
            let refusal = refused(refusal.err().expect("an invalid query opens nothing"));
            assert_eq!(refusal.message, asked.errors[0].message);
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.protocol")]
fn a_call_is_a_stream_only_on_the_stream_protocol() {
    fn call<O>(txn: Option<&str>, operation: O) -> Vec<u8>
    where
        O: serde::Serialize,
    {
        defra_core::cbor::to_vec(&Call {
            version: 1,
            token: None,
            txn: txn.map(str::to_owned),
            operation,
        })
        .unwrap()
    }
    let subscribe = |txn| {
        call(
            txn,
            StreamOperation::Subscribe {
                query: "subscription { __typename }".into(),
                operation_name: None,
                variables: None,
            },
        )
    };
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (plain(true).await, plain(true).await);
            let address = wait_for_listen_addr(&target).await;
            let ask = |protocol, body| send(&caller, &address, protocol, body);
            let graphql = call(
                None,
                Operation::Graphql {
                    query: "query { __typename }".into(),
                    operation_name: None,
                    variables: None,
                    enable_signing: None,
                },
            );
            for (protocol, body) in [
                (DefraProtocol::Rpc, subscribe(None)),
                (DefraProtocol::RpcStream, graphql),
            ] {
                let Reply::Error(refusal) = ask(protocol, body).await else {
                    panic!("a call on the wrong protocol ran");
                };
                assert_eq!(refusal.status, 400);
                assert!(refusal.message.starts_with("invalid P2P RPC request: "));
            }
            let in_txn = ask(DefraProtocol::RpcStream, subscribe(Some("1"))).await;
            assert_eq!(
                in_txn,
                Reply::Error(Failure::new(
                    400,
                    "a subscription cannot run in a transaction"
                ))
            );
            let events = call(Some("1"), StreamOperation::Events { event: None });
            assert_eq!(
                ask(DefraProtocol::RpcStream, events).await,
                Reply::Error(Failure::new(
                    400,
                    "an event stream cannot run in a transaction"
                ))
            );
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription")]
fn a_subscription_says_it_is_open_and_delivers_a_change_as_http_does() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let owner = owner();
            let (target, caller) = (target(&owner).await, plain(true).await);
            target
                .add_collection("type Users { name: String }")
                .await
                .unwrap();
            let address = wait_for_listen_addr(&target).await;
            let client: RpcClient = caller
                .peer_client(&address, Some(owner.token(&address, 600)))
                .unwrap();
            let mut stream = client
                .subscribe(query::QueryRequest::new("subscription { Users { name } }"))
                .await
                .unwrap();
            let written = target
                .execute(r#"mutation { add_Users(input: [{ name: "Ada" }]) { name } }"#)
                .await;
            assert!(written.errors.is_empty(), "{:?}", written.errors);
            let Some(Ok(Item::Data(first))) = within("the result", stream.next()).await else {
                panic!("no result");
            };
            let first: serde_json::Value = serde_json::from_slice(&first).unwrap();
            assert_eq!(
                first["data"]["Users"],
                serde_json::json!([{ "name": "Ada" }])
            );
            drop(stream);
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription")]
fn an_empty_operation_name_is_none_and_a_mutation_is_no_subscription() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (plain(true).await, plain(true).await);
            target
                .add_collection("type Users { name: String }")
                .await
                .unwrap();
            let address = wait_for_listen_addr(&target).await;
            let call = |query: &str| {
                defra_core::cbor::to_vec(&Call {
                    version: 1,
                    token: None,
                    txn: None,
                    operation: StreamOperation::Subscribe {
                        query: query.into(),
                        operation_name: Some(String::new()),
                        variables: None,
                    },
                })
                .unwrap()
            };
            let ask = |query| send(&caller, &address, DefraProtocol::RpcStream, call(query));
            assert_eq!(ask("subscription { Users { name } }").await, Reply::Ready);
            let refusal = ask(r#"mutation { add_Users(input: [{ name: "Ada" }]) { name } }"#).await;
            assert!(matches!(refusal, Reply::Error(_)), "{refusal:?}");
            let stored = target.execute("query { Users { name } }").await;
            assert_eq!(stored.data.unwrap()["Users"], serde_json::json!([]));
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
fn an_event_stream_needs_the_permission_of_its_events() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (owner, stranger) = (owner(), owner());
            let (target, caller) = (target(&owner).await, plain(true).await);
            let address = wait_for_listen_addr(&target).await;
            let client = caller
                .peer_client(&address, Some(stranger.token(&address, 600)))
                .unwrap();
            for event in [
                None,
                Some("topic-peer-event"),
                Some("acp-cache-invalidated"),
                Some("update"),
                Some("merge-complete"),
            ] {
                let opened = client.events(event.map(str::to_owned)).await;
                let refusal = refused(opened.err().expect("a stranger opens nothing"));
                assert!(
                    refusal
                        .message
                        .contains("not authorized to perform operation"),
                    "{event:?}: {refusal}"
                );
            }
            // Every event needs all three permissions, so each alone is missed.
            let all = [
                NodePermission::DocumentRead,
                NodePermission::P2pPeerInfo,
                NodePermission::DacStatus,
            ];
            let did = |of: &Owner| identity::Did::new(of.did.clone()).unwrap();
            for missing in all {
                let partial = super::peer_streams::owner();
                for held in all.into_iter().filter(|held| *held != missing) {
                    let nac = target.nac_manager();
                    nac.add_permission_grant(&did(&owner), &did(&partial), held)
                        .await
                        .unwrap();
                }
                let client = caller
                    .peer_client(&address, Some(partial.token(&address, 600)))
                    .unwrap();
                let opened = client.events(None).await;
                let refusal = refused(opened.err().expect("a permission is missing"));
                assert!(
                    refusal.message.contains(missing.as_str()),
                    "{missing:?}: {refusal}"
                );
            }
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

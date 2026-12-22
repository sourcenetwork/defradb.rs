use std::time::Duration;

use vera_jsonrpc::LocalRpcError;

use super::*;
use crate::error::EmbeddedError;

fn node_error(code: i32) -> Failure {
    Failure::from_node(
        "vera_getReceiptProof",
        LocalRpcError::Call {
            code,
            message: "proof capacity is occupied".into(),
            data: Some(r#"{"retryable":true}"#.into()),
        },
    )
}

#[test]
fn a_node_error_keeps_its_code_and_is_retried_as_it_is_over_http() {
    for (code, retried) in [
        (-32002, true),
        (-32000, true),
        (-32602, false),
        (-32601, false),
    ] {
        let error = client_error(node_error(code));
        assert!(
            matches!(&error, ClientError::Rpc { code: kept, message }
                if *kept == i64::from(code) && message == "proof capacity is occupied"),
            "{error:?}"
        );
        assert_eq!(error.retryable(), retried, "{code}");
        assert_eq!(
            error.to_string(),
            format!("RPC error ({code}): proof capacity is occupied")
        );
    }
}

#[test]
fn a_stopped_node_is_told_apart_from_a_busy_one_and_is_not_asked_again() {
    let stopped = client_error(Failure::from_node(
        "vera_sendNativeTx",
        LocalRpcError::Stopped,
    ));
    assert!(matches!(
        &stopped,
        ClientError::Transport {
            retryable: false,
            ..
        }
    ));
    assert!(!stopped.retryable());
    assert_eq!(
        stopped.to_string(),
        "transport: vera_sendNativeTx: the embedded Vera node has stopped"
    );

    let busy = client_error(node_error(-32002));
    assert!(matches!(busy, ClientError::Rpc { code: -32002, .. }));
    assert!(busy.retryable());
}

#[test]
fn an_oversized_or_malformed_result_is_refused_in_the_http_transports_terms() {
    assert!(matches!(
        client_error(Failure::TooLarge),
        ClientError::InvalidResponse("response exceeds byte limit")
    ));
    let malformed = serde_json::from_str::<Value>("{").unwrap_err();
    assert!(matches!(
        client_error(Failure::Malformed(malformed)),
        ClientError::Json(_)
    ));
}

#[test]
fn a_payload_the_node_cannot_take_is_not_asked_again() {
    for (error, said) in [
        (
            LocalRpcError::Payload("key must be a string".into()),
            "transport: vera_sendNativeTx: invalid JSON-RPC payload: key must be a string",
        ),
        (
            LocalRpcError::Subscription("7".into()),
            "transport: vera_sendNativeTx: subscription failed: 7",
        ),
    ] {
        let error = client_error(Failure::from_node("vera_sendNativeTx", error));
        assert!(!error.retryable());
        assert_eq!(error.to_string(), said);
    }
    let params = client_error(Failure::Channel(EmbeddedError::Params {
        method: "vera_sendNativeTx".into(),
        found: "an object",
    }));
    assert!(!params.retryable());
}

#[test]
fn a_node_that_gave_no_answer_in_time_is_asked_again_as_after_an_http_timeout() {
    let elapsed = client_error(Failure::Elapsed {
        method: "vera_getReceiptProof".into(),
        deadline: Duration::from_secs(5),
    });
    assert!(matches!(
        &elapsed,
        ClientError::Transport {
            retryable: true,
            ..
        }
    ));
    assert!(elapsed.retryable());
    assert_eq!(
        elapsed.to_string(),
        "transport: vera_getReceiptProof: no answer from the embedded Vera node within 5s"
    );
}

#[test]
fn a_wait_cut_short_by_a_stopping_runtime_is_not_asked_again() {
    let stopping = client_error(Failure::Channel(EmbeddedError::Runtime {
        method: "vera_getReceiptProof".into(),
        reason: edge::EdgeError::Closed,
    }));
    assert!(!stopping.retryable());
    assert_eq!(
        stopping.to_string(),
        "transport: vera_getReceiptProof: the network runtime is shutting down"
    );
}

#[test]
fn a_backups_refusal_is_not_asked_again_until_a_switch() {
    let refused = client_error(Failure::from_node(
        "vera_sendNativeTx",
        LocalRpcError::Call {
            code: -32002,
            message: "this node is a backup".into(),
            data: Some(r#"{"retryable":true,"role":"backup"}"#.into()),
        },
    ));
    assert!(!refused.retryable(), "{refused:?}");
    assert!(refused.standby(), "{refused:?}");
    assert_eq!(
        refused.to_string(),
        "transport: vera_sendNativeTx: the embedded Vera node is a backup and takes no submission"
    );
}

#[test]
fn a_backups_refusal_the_forwarder_did_not_relay_stays_a_standby() {
    let unrouted = not_relayed(
        ClientError::Transport {
            retryable: true,
            message: "the recipient does not hold the requested active term".into(),
        },
        Relay::Answered,
    );
    assert!(unrouted.standby() && unrouted.retryable(), "{unrouted:?}");
    assert_eq!(
        unrouted.to_string(),
        "transport: vera_sendNativeTx: the embedded Vera node is a backup and takes no \
         submission; the active device did not take it: transport: the recipient does not \
         hold the requested active term"
    );
    let refused = not_relayed(
        ClientError::Rpc {
            code: -32000,
            message: "nonce mismatch".into(),
        },
        Relay::Answered,
    );
    assert!(
        !refused.standby(),
        "the active device's answer is a node's answer"
    );
}

#[test]
fn a_forward_with_no_answer_in_time_is_not_said_to_be_refused() {
    let unanswered = not_relayed(
        client_error(Failure::Elapsed {
            method: SEND.to_owned(),
            deadline: std::time::Duration::from_secs(1),
        }),
        Relay::Unanswered,
    );
    assert!(
        unanswered.standby() && unanswered.retryable(),
        "{unanswered:?}"
    );
    let message = unanswered.to_string();
    assert!(
        message.contains("the active device may have taken it")
            && !message.contains("did not take it"),
        "{message}"
    );
}

#[derive(Clone)]
struct Node(bool);

impl crate::sent::Stops for Node {
    fn stopped(&self) -> bool {
        self.0
    }
}

#[test]
fn an_ask_after_a_switch_is_answered_as_the_stopped_node_that_took_the_submission() {
    let sent = Sent::new();
    sent.record("0x01", &Node(true));
    let asked = receipt(&sent, "0x01", Ok(Value::Null)).map_err(client_error);
    let error = asked.expect_err("the node that took it stopped");
    assert!(!error.retryable());
    assert_eq!(
        error.to_string(),
        "transport: vera_getReceiptProof: the embedded Vera node has stopped"
    );
}

#[test]
fn an_ask_answered_by_the_node_that_took_the_submission_waits_on() {
    let sent = Sent::new();
    sent.record("0x01", &Node(false));
    assert_eq!(
        receipt(&sent, "0x01", Ok(Value::Null)).unwrap(),
        Value::Null
    );
    assert_eq!(
        receipt(&sent, "0x02", Ok(Value::Null)).unwrap(),
        Value::Null
    );
}

#[test]
fn a_receipt_the_new_node_holds_is_returned_though_the_old_node_stopped() {
    let sent = Sent::new();
    sent.record("0x01", &Node(true));
    let found = serde_json::json!({ "revision": { "height": 3 } });
    assert_eq!(receipt(&sent, "0x01", Ok(found.clone())).unwrap(), found);
    assert_eq!(
        receipt(&sent, "0x01", Ok(Value::Null)).unwrap(),
        Value::Null,
        "the record let go of it with its receipt"
    );
}

const NODE_STATUS: &str = "vera_nodeStatus";
const STATUS_BYTES: usize = 64 << 10;

struct HolderStatus;

impl RpcTransport for HolderStatus {
    fn call<'request>(
        &'request self,
        method: &'request str,
        params: Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'request, vera::Result<Value>> {
        assert_eq!(method, NODE_STATUS);
        assert_eq!(params, serde_json::json!([]));
        assert_eq!(max_bytes, STATUS_BYTES);
        Box::pin(async { Ok(serde_json::json!({ "finalizedHeight": 31 })) })
    }
}

#[nuclei::test]
async fn a_backup_samples_status_from_its_holder_and_refuses_an_absent_route() {
    let edge = edge::testing::edge();
    let local = edge::compat(async {
        vera_jsonrpc::RpcServer::new(
            vera_jsonrpc::NodeState::new(7, 0, 1),
            "127.0.0.1:0".parse().unwrap(),
        )
        .into_local()
        .unwrap()
    })
    .await;
    let transport = EmbeddedTransport::linked(
        crate::link::Link::new(local.clone(), true),
        Duration::from_secs(2),
        &edge,
    );
    let relay = transport.with_submission_relay(Arc::new(HolderStatus));
    let params = || serde_json::json!([]);
    assert!(transport
        .call_holder(NODE_STATUS, params(), STATUS_BYTES)
        .await
        .is_err());
    assert_eq!(
        relay
            .call_holder(NODE_STATUS, params(), STATUS_BYTES)
            .await
            .unwrap()["finalizedHeight"],
        31
    );
    assert_eq!(
        relay
            .call(NODE_STATUS, serde_json::json!([]), STATUS_BYTES)
            .await
            .unwrap()["chainId"],
        7
    );

    #[cfg(feature = "node")]
    {
        transport.rpc.open_local_fixture(&local, false);
        assert_eq!(
            relay
                .call_holder(NODE_STATUS, params(), STATUS_BYTES)
                .await
                .unwrap()["chainId"],
            7
        );
    }
}

use super::{run, TestNode};
use crate::disconnect_gate::MAX_GATED_PEERS;
use crate::{AdmissionAuthority, PincTransport};
use p2p::transport::{P2PTransport, PeerId};

#[test]
fn a_disconnect_is_not_an_operator_revocation() {
    run(async {
        let a = TestNode::spawn().await;
        let b = TestNode::spawn().await;
        a.transport.disconnect(&b.id).await.unwrap();
        assert!(!a.transport.is_peer_revoked(&b.id).await.unwrap());
        a.transport
            .allow_peer(&b.id, AdmissionAuthority::admit_only())
            .await
            .unwrap();
        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn an_explicit_connect_cannot_lift_a_denial_in_either_operation_order() {
    run(async {
        for deny_first in [false, true] {
            let a = TestNode::spawn().await;
            let b = TestNode::spawn().await;
            if deny_first {
                a.transport.deny_peer(&b.id).await.unwrap();
            }
            a.transport.disconnect(&b.id).await.unwrap();
            if !deny_first {
                a.transport.deny_peer(&b.id).await.unwrap();
            }
            let result = a
                .transport
                .dial_explicit(&b.id, b.transport.listen_addresses().await.unwrap())
                .await;
            assert!(result.is_err(), "a connect lifted the operator denial");
            assert!(a.transport.is_peer_revoked(&b.id).await.unwrap());
            assert!(a.transport.connected_peers().await.unwrap().is_empty());
            a.shutdown().await;
            b.shutdown().await;
        }
    });
}

async fn disconnect_many(transport: &PincTransport) {
    for index in 0..MAX_GATED_PEERS {
        transport
            .disconnect(&PeerId::new(format!("{index:064x}")))
            .await
            .unwrap();
    }
}

#[test]
fn disconnect_eviction_preserves_operator_denials() {
    run(async {
        let node = TestNode::spawn().await;
        let denied = TestNode::spawn().await;
        node.transport.deny_peer(&denied.id).await.unwrap();
        node.transport.disconnect(&denied.id).await.unwrap();
        disconnect_many(&node.transport).await;
        assert!(node.transport.is_peer_revoked(&denied.id).await.unwrap());
        assert_eq!(
            node.transport
                .disconnect_gate()
                .await
                .unwrap()
                .unwrap()
                .blocked_evicted_total,
            1
        );
        node.shutdown().await;
        denied.shutdown().await;
    });
}

#[test]
fn disconnects_do_not_consume_operator_revocation_capacity() {
    run(async {
        let node = TestNode::spawn().await;
        let denied = TestNode::spawn().await;
        disconnect_many(&node.transport).await;
        node.transport.deny_peer(&denied.id).await.unwrap();
        assert!(node.transport.is_peer_revoked(&denied.id).await.unwrap());
        node.shutdown().await;
        denied.shutdown().await;
    });
}

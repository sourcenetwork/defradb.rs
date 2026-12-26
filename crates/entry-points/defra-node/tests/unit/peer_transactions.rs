use super::*;
use defra_core::RequestContext;

/// A node with P2P ends what a peer without an identity left open once that
/// peer is gone, with no HTTP server and no idle limit configured.
#[test]
fn a_disconnected_peers_anonymous_transaction_ends() {
    edge::testing::edge()
        .block_on(async {
            init_tracing();
            let node = || {
                Node::builder()
                    .with_development(true)
                    .with_pinc(test_p2p_config())
                    .build()
            };
            let (serving, peer) = (node().await.unwrap(), node().await.unwrap());
            let address = wait_for_listen_addr(&serving).await;
            let to_serving = peer.p2p().unwrap();
            to_serving.connect_peer(&address).await.unwrap();
            wait_for_connected_peer(&serving).await;

            let peer_id = to_serving.local_peer_id().await.unwrap();
            let anonymous = RequestContext::default().with_remote_peer(peer_id.as_str());
            let named = anonymous
                .clone()
                .with_identity(Some("did:key:alice".to_owned()));
            let runner = serving.runner();
            let left = runner.begin_txn_as(&anonymous, false).await.unwrap();
            let kept = runner.begin_txn_as(&named, false).await.unwrap();
            let mut gone = serving.subscribe(&[events::EventName::PeerConnection]);
            peer.shutdown().await.unwrap();
            loop {
                let message = edge::testing::edge()
                    .timeout(Duration::from_secs(20), gone.recv())
                    .await
                    .expect("the peer's disconnect was not announced")
                    .unwrap();
                if matches!(
                    &message.data,
                    events::MessageData::PeerConnection(change) if !change.connected
                ) {
                    break;
                }
            }
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                match runner.txn_outcome_as(&anonymous, &left).await.unwrap() {
                    query::txn::TransactionOutcome::Open => {}
                    ended => {
                        assert_eq!(ended, query::txn::TransactionOutcome::Aborted);
                        break;
                    }
                }
                assert!(Instant::now() < deadline, "the transaction is still open");
                edge::testing::edge().sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(
                runner.txn_outcome_as(&named, &kept).await.unwrap(),
                query::txn::TransactionOutcome::Open
            );
            runner.discard_txn_as(&named, &kept).await.unwrap();
            serving.shutdown().await.unwrap();
        })
        .unwrap()
}

//! How an embedding application names a peer for the node API.

use super::*;
use crate::Error;
use defra_p2p_adapter::rpc::PeerNameError;

async fn node() -> Node {
    Node::builder()
        .with_development(true)
        .with_pinc(test_p2p_config())
        .build()
        .await
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.embedded")]
fn a_peer_is_named_in_any_capitals_and_this_nodes_own_id_is_refused() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (node().await, node().await);
            let address = wait_for_listen_addr(&target).await;
            let (id, _) = address.split_once('@').expect("an address with an ID");

            // The address is dialed, so the call is the proof that the
            // capitals named the peer.
            for named in [
                address.to_uppercase(),
                format!("pinc://{address}").to_uppercase(),
            ] {
                let client = caller.peer_client(&named, None).unwrap();
                let begun = client.begin_transaction(true).await.unwrap();
                client.discard_transaction(begun).await.unwrap();
            }
            assert!(caller.peer_client(&id.to_uppercase(), None).is_ok());

            let own = wait_for_listen_addr(&caller).await;
            let (own, _) = own.split_once('@').expect("an address with an ID");
            for named in [own.to_owned(), own.to_uppercase()] {
                let refused = caller.peer_client(&named, None).err().expect("refused");
                assert!(
                    matches!(&refused, Error::PeerName(PeerNameError::Own(id)) if id == own),
                    "{refused}"
                );
            }
            let refused = caller
                .peer_client("not a peer", None)
                .err()
                .expect("refused");
            assert!(
                refused.to_string().starts_with("invalid peer ID"),
                "{refused}"
            );
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

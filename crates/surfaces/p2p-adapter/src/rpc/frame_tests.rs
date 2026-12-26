//! What a reader knows of the peer's bytes when a read fails.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_pinc::{DefraProtocol, DefraRegistration, InboundStream, StreamHandler};
use p2p::P2PTransport;
use regolith::sync::OnceCell;

use super::*;
use crate::rpc::client::tests::endpoint;

const LONG: Duration = Duration::from_secs(30);

/// Reads one message and says whether the reader held bytes of it when the
/// read failed, and whether the failure alone says the peer sent none.
struct Hears {
    told: Arc<OnceCell<(bool, bool)>>,
}

#[async_trait]
impl StreamHandler for Hears {
    async fn handle(&self, stream: &mut InboundStream) {
        let mut reader = Reader::new(&mut stream.recv);
        let error = reader.read::<Reply>().await.unwrap_err();
        let _ = self.told.set((reader.holds_bytes(), error.says_nothing()));
        let _ = stream.send.finish().await;
    }
}

/// What the target of a stream that the caller wrote `bytes` to, and finished,
/// found of them.
async fn heard(bytes: &[u8]) -> (bool, bool) {
    let told = Arc::new(OnceCell::new());
    let target = endpoint(vec![DefraRegistration::new(
        DefraProtocol::RpcStream,
        LONG,
        Arc::new(Hears { told: told.clone() }),
    )])
    .await;
    let addrs = target.listen_addresses().await.unwrap();
    let peer = target.local_peer_id().clone();
    let (mut send, mut recv) = endpoint(Vec::new())
        .await
        .open_defra_stream(&peer, addrs, DefraProtocol::RpcStream, vec![1])
        .await
        .unwrap();
    if !bytes.is_empty() {
        send.write_all(bytes).await.unwrap();
    }
    send.finish().await.unwrap();
    recv.read_to_end(MAX_MESSAGE).await.unwrap();
    *told.get().expect("the handler read")
}

/// A stream that ends before any byte of a message says the peer sent
/// nothing; one that ends after some of it does not, which is what stops a
/// refusal of the request half from outranking it.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_read_that_ended_after_some_of_a_message_does_not_say_nothing() {
    edge::testing::edge()
        .block_on(async {
            p2p::rt::time::timeout(LONG, async {
                assert_eq!(heard(&[]).await, (false, true), "nothing sent");
                assert_eq!(heard(&[0, 0]).await, (true, false), "half a length");
                assert_eq!(heard(&[0, 0, 0, 9, 1]).await, (true, false), "half a body");
            })
            .await
            .expect("the test finishes in time");
        })
        .unwrap();
}

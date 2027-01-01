use std::time::Duration;

use super::*;
use crate::{Node, PincConfig};
use defra_pinc::{PincAllowlistConfig, Priority, RESET_CANCELLED};

struct Reply;

#[async_trait]
impl StreamHandler for Reply {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        stream.send.write_all(b"ready").await.unwrap();
        stream.send.finish().await.unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_context")]
fn a_pending_handler_resets_before_install_and_serves_afterwards() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let protocol = StreamProtocol::new(
            b"/test/pending/1",
            Priority::Sync,
            1024,
            Duration::from_secs(30),
        );
        let pending = Arc::new(PendingStreamHandler::new());
        let server = Node::builder()
            .with_pinc(PincConfig {
                allowlist: PincAllowlistConfig::AcceptAll,
                ..Default::default()
            })
            .with_stream_protocol(protocol, pending.clone())
            .build()
            .await
            .unwrap();
        let client = Node::builder()
            .with_pinc(PincConfig::default())
            .build()
            .await
            .unwrap();
        let address = server
            .p2p_system()
            .unwrap()
            .ops()
            .listen_addresses()
            .await
            .unwrap()
            .into_iter()
            .find(|addr| addr.contains('@'))
            .expect("pinc address");

        // The test deadline must beat the protocol deadline: a hung handler
        // would otherwise produce the same reset as an unfinished reply.
        edge.timeout(Duration::from_secs(10), async {
            let (mut send, mut recv) = client
                .open_p2p_stream(&address, &protocol, vec![])
                .await
                .unwrap();
            let error = recv.read_to_end(32).await.unwrap_err();
            assert!(
                matches!(
                    error,
                    defra_pinc::Error::StreamReset {
                        code: RESET_CANCELLED,
                        ..
                    }
                ),
                "{error}"
            );
            let error = send
                .finish()
                .await
                .expect_err("an upload no handler took read as handled");
            assert!(
                matches!(
                    error,
                    defra_pinc::Error::StreamReset {
                        code: RESET_CANCELLED,
                        ..
                    }
                ),
                "{error}"
            );

            pending.install(Arc::new(Reply));
            let (mut send, mut recv) = client
                .open_p2p_stream(&address, &protocol, vec![])
                .await
                .unwrap();
            send.finish().await.unwrap();
            assert_eq!(recv.read_to_end(32).await.unwrap(), b"ready");
        })
        .await
        .expect("pending stream did not reset and recover");
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .unwrap();
}

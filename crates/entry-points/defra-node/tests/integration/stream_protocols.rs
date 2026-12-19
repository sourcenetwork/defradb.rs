use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use defra_node::defra_pinc::{InboundStream, Priority, StreamHandler, StreamProtocol};
use defra_node::{Node, StreamContext};
use regolith::sync::Atom;

struct DropHandler {
    dropped: Arc<AtomicBool>,
}

impl Drop for DropHandler {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

#[async_trait]
impl StreamHandler for DropHandler {
    async fn handle(&self, _stream: &mut InboundStream) {}
}

#[test]
fn stream_context_names_the_node_and_its_handler_is_freed_with_the_node() {
    let dropped = Arc::new(AtomicBool::new(false));
    let seen_local = Arc::new(Atom::new(None::<String>));
    let drop_flag = Arc::clone(&dropped);
    let local_slot = Arc::clone(&seen_local);
    let protocol = StreamProtocol {
        tag: b"/test/drop/1",
        priority: Priority::Sync,
        max_message: 1024,
        deadline: Duration::from_secs(5),
    };

    edge::testing::edge()
        .block_on(async move {
            let node = Node::builder()
                .with_pinc(crate::pinc_peers::pinc_config())
                .with_stream_protocol_with(protocol, move |context: StreamContext| {
                    assert!(context.node().is_some(), "the node is still assembled");
                    local_slot.store(Some(context.local_peer_id().as_str().to_owned()));
                    Arc::new(DropHandler {
                        dropped: Arc::clone(&drop_flag),
                    }) as Arc<dyn StreamHandler>
                })
                .build()
                .await
                .unwrap();
            let expected = node
                .p2p_system()
                .expect("p2p system")
                .ops()
                .local_peer_id()
                .await
                .unwrap();
            assert_eq!(seen_local.load_clone().as_deref(), Some(expected.as_str()));
            drop(node);
        })
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    while !dropped.load(Ordering::Acquire) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        dropped.load(Ordering::Acquire),
        "dropping the node did not free its stream handler"
    );
}

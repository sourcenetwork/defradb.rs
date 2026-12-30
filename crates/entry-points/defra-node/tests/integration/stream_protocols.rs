use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_node::defra_pinc::{InboundStream, Priority, StreamHandler, StreamProtocol};
use defra_node::{Node, StreamContext};
use regolith::sync::{Atom, Event};

struct DropHandler {
    dropped: Arc<Event>,
}

impl Drop for DropHandler {
    fn drop(&mut self) {
        self.dropped.set();
    }
}

#[async_trait]
impl StreamHandler for DropHandler {
    async fn handle(&self, _stream: &mut InboundStream) {}
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_context")]
fn stream_context_names_the_node_and_its_handler_is_freed_with_the_node() {
    let dropped = Arc::new(Event::new());
    let seen_local = Arc::new(Atom::new(None::<String>));
    let drop_flag = Arc::clone(&dropped);
    let local_slot = Arc::clone(&seen_local);
    let protocol = protocol("/test/drop/1");

    let edge = edge::testing::edge();
    edge.block_on(async {
        let node = Node::builder()
            .with_pinc(crate::pinc_peers::pinc_config())
            .with_stream_protocol_with(protocol, move |context: StreamContext| {
                assert!(context.node().is_some(), "the node is still assembled");
                local_slot.store(Some(context.local_peer_id().as_str().to_owned()));
                Arc::new(DropHandler { dropped: drop_flag }) as Arc<dyn StreamHandler>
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
        edge.timeout(Duration::from_secs(10), dropped.wait())
            .await
            .expect("dropping the node did not free its stream handler");
    })
    .unwrap();
}

fn protocol(tag: &'static str) -> StreamProtocol {
    StreamProtocol::new(tag.as_bytes(), Priority::Sync, 1024, Duration::from_secs(5))
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_context")]
fn a_node_given_an_edge_frees_its_handler_when_dropped() {
    let dropped = Arc::new(Event::new());
    let drop_flag = Arc::clone(&dropped);
    let edge = edge::testing::edge();
    let given = edge.clone();
    edge.block_on(async {
        let node = Node::builder()
            .with_edge(given)
            .with_pinc(crate::pinc_peers::pinc_config())
            .with_stream_protocol_with(protocol("/test/edge-drop/1"), move |_| {
                Arc::new(DropHandler { dropped: drop_flag }) as Arc<dyn StreamHandler>
            })
            .build()
            .await
            .unwrap();
        let peer = Arc::clone(node.p2p_system().unwrap());
        drop(node);
        edge.timeout(Duration::from_secs(10), dropped.wait())
            .await
            .expect("a retained peer kept the stream handler alive");
        drop(peer);
    })
    .unwrap();
}

type MakeHandler = Box<dyn FnOnce(StreamContext) -> Arc<dyn StreamHandler> + Send>;

fn context_slot() -> (Arc<Atom<Option<StreamContext>>>, MakeHandler) {
    let slot = Arc::new(Atom::new(None::<StreamContext>));
    let fill = Arc::clone(&slot);
    let make: MakeHandler = Box::new(move |context: StreamContext| {
        fill.store(Some(context));
        Arc::new(DropHandler {
            dropped: Arc::new(Event::new()),
        }) as Arc<dyn StreamHandler>
    });
    (slot, make)
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_context")]
fn the_context_refuses_once_the_node_shuts_down() {
    let (slot, make) = context_slot();
    edge::testing::edge()
        .block_on(async move {
            let node = Node::builder()
                .with_pinc(crate::pinc_peers::pinc_config())
                .with_stream_protocol_with(protocol("/test/shutdown/1"), make)
                .build()
                .await
                .unwrap();
            let context = slot.load_clone().expect("make ran in build");
            let held = context.node().expect("the node is live");
            node.shutdown().await.unwrap();
            assert!(
                context.node().is_none(),
                "the context upgraded after shutdown"
            );
            assert!(held.is_shutdown());
            let response = held.execute("query { __typename }").await;
            assert!(response.data.is_none());
            assert_eq!(
                response.errors.first().map(|e| e.message.as_str()),
                Some("the node is shutting down")
            );
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_context")]
fn a_held_handle_refuses_once_the_node_is_dropped() {
    let (slot, make) = context_slot();
    let edge = edge::testing::edge();
    let given = edge.clone();
    edge.block_on(async move {
        let node = Node::builder()
            .with_edge(given)
            .with_pinc(crate::pinc_peers::pinc_config())
            .with_stream_protocol_with(protocol("/test/held/1"), make)
            .build()
            .await
            .unwrap();
        let context = slot.load_clone().expect("make ran in build");
        let held = context.node().expect("the node is live");
        drop(node);
        assert!(context.node().is_none(), "the context upgraded after drop");
        assert!(held.is_shutdown());
        let response = held.execute("query { __typename }").await;
        assert!(response.data.is_none(), "a held handle answered after drop");
        assert_eq!(
            response.errors.first().map(|e| e.message.as_str()),
            Some("the node is shutting down")
        );
    })
    .unwrap();
}

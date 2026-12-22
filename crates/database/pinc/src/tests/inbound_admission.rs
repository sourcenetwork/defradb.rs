//! A stream is stopped before its body is read when its tag is unknown or
//! its message is too large, and an admitted body is held until handled.
//!
//! The peer is a bare pinc endpoint on a thread of its own, so the
//! assertions are about what the node does with bytes on the wire.

use std::rc::Rc;
use std::time::Duration;

use super::{loopback, run, seed, TestNode};
use crate::endpoint::NucleiIo;
use crate::serve::{RESET_MESSAGE_TOO_LARGE, RESET_STALLED, RESET_UNKNOWN_SERVICE};
use crate::services::{self, ALPN_MUX};
use crate::PincTransport;
use p2p::transport::{P2PTransport, TransportEvent};

#[derive(Clone, Copy)]
enum StopSide {
    Request,
    Reply,
}

/// What the bare peer saw after writing `tag` and a length of `len`: the
/// code the node stopped the stream with, or `None` when it did not.
async fn stop_code(node: &PincTransport, tag: &'static [u8], len: u32) -> Option<u64> {
    stop_code_after(
        node,
        tag,
        len.to_be_bytes().to_vec(),
        Duration::ZERO,
        StopSide::Request,
    )
    .await
}

/// The stop on the chosen stream half after writing `tag` and `head` and
/// waiting `pause`, or `None` if it was not stopped.
async fn stop_code_after(
    node: &PincTransport,
    tag: &'static [u8],
    head: Vec<u8>,
    pause: Duration,
    side: StopSide,
) -> Option<u64> {
    let addrs = super::super::addr::socket_addrs(&node.listen_addresses().await.unwrap());
    let target = super::super::addr::node_id(node.local_peer_id()).unwrap();
    let seed = seed();
    edge::testing::edge()
        .spawn_pinned(move || async move {
            let socket = nuclei::Handle::<std::net::UdpSocket>::bind(loopback())
                .await
                .unwrap();
            let local = socket.local_addr().unwrap();
            let ep = pinc::Pinc::builder()
                .seed(&seed)
                .unwrap()
                .alpn(ALPN_MUX)
                .local_addr(local)
                .limits(pinc::Limits {
                    connections: 2,
                    ..pinc::Limits::default()
                })
                .build_io(NucleiIo {
                    socket: Rc::new(socket),
                })
                .unwrap();
            let runner = ep.clone();
            let _run = nuclei::spawn_local(async move {
                let _ = runner.run().await;
            });
            let mut to = pinc::NodeAddr::new(target);
            to.direct = addrs;
            let connection = ep.connect(to, ALPN_MUX).await.unwrap();
            let (mut send, mut recv) = connection.open_bi_tagged(tag).await.unwrap();
            send.write_all(&head).await.unwrap();
            p2p::rt::time::sleep(pause).await;
            // A reply reset need not stop an already-consumed request's sending half.
            let code = p2p::rt::time::timeout(Duration::from_secs(3), async {
                let error = match side {
                    StopSide::Reply => match recv.read(&mut [0u8; 1]).await {
                        Err(error) => error,
                        Ok(_) => return None,
                    },
                    StopSide::Request => loop {
                        match send.write(&[0u8; 1024]).await {
                            Err(error) => break error,
                            Ok(_) => p2p::rt::time::sleep(Duration::from_millis(10)).await,
                        }
                    },
                };
                match error.kind() {
                    pinc::ErrorKind::Stopped(code) | pinc::ErrorKind::Reset(code) => Some(code),
                    _ => None,
                }
            })
            .await
            .ok()
            .flatten();
            ep.close().await;
            code
        })
        .await
        .unwrap()
}

#[test]
fn an_unknown_tag_is_stopped() {
    run(async {
        let node = TestNode::spawn().await;
        assert_eq!(
            stop_code(&node.transport, b"/defra-pinc/nope/0.1", 16).await,
            Some(RESET_UNKNOWN_SERVICE)
        );
        node.shutdown().await;
    });
}

#[test]
fn an_oversized_message_is_stopped_before_its_body_is_read() {
    run(async {
        let node = TestNode::spawn().await;
        let too_large = u32::try_from(services::MAX_MANAGE_MSG_SIZE + 1).unwrap();
        assert_eq!(
            stop_code(&node.transport, services::STREAM_MANAGE, too_large).await,
            Some(RESET_MESSAGE_TOO_LARGE)
        );
        let snapshot = node.transport.inbound_budget().await.unwrap();
        let control = snapshot
            .iter()
            .find(|class| class.class == "control")
            .unwrap();
        assert_eq!(control.oversized_resets, 1);
        node.shutdown().await;
    });
}

/// A refusal reaches a sender waiting on the reply too: a stopped request half
/// alone reads as a clean end to a sender that has finished writing.
#[test]
fn a_refused_stream_also_resets_its_reply() {
    run(async {
        let node = TestNode::spawn().await;
        let too_large = u32::try_from(services::MAX_MANAGE_MSG_SIZE + 1).unwrap();
        assert_eq!(
            stop_code_after(
                &node.transport,
                services::STREAM_MANAGE,
                too_large.to_be_bytes().to_vec(),
                Duration::ZERO,
                StopSide::Reply
            )
            .await,
            Some(RESET_MESSAGE_TOO_LARGE)
        );
        assert_eq!(
            stop_code_after(
                &node.transport,
                b"/defra-pinc/nope/0.1",
                16u32.to_be_bytes().to_vec(),
                Duration::ZERO,
                StopSide::Reply
            )
            .await,
            Some(RESET_UNKNOWN_SERVICE)
        );
        node.shutdown().await;
    });
}

#[test]
fn a_direct_topic_payload_over_the_topic_limit_is_stopped() {
    run(async {
        let node = TestNode::spawn().await;
        let body = crate::wire::encode(&crate::topics::DirectTopicMessage {
            topic: "encryption".to_owned(),
            payload: vec![7; crate::endpoint::MAX_TOPIC_MESSAGE + 1],
        })
        .unwrap();
        assert!(body.len() <= services::MAX_DIRECT_TOPIC_MESSAGE);
        let mut framed = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        framed.extend_from_slice(&body);
        assert_eq!(
            stop_code_after(
                &node.transport,
                services::STREAM_GOSSIP,
                framed,
                Duration::ZERO,
                StopSide::Reply
            )
            .await,
            Some(RESET_MESSAGE_TOO_LARGE)
        );
        let snapshot = node.transport.inbound_budget().await.unwrap();
        let priority = services::lookup(services::STREAM_GOSSIP).unwrap().priority;
        let class = snapshot
            .iter()
            .find(|class| class.class == priority.name())
            .unwrap();
        assert_eq!(class.oversized_resets, 1);
        node.shutdown().await;
    });
}

/// A peer that names a service, sends one byte of the length and stops holds
/// a task slot until the idle deadline stops the stream.
#[test]
fn a_stream_that_stalls_inside_its_length_is_stopped() {
    run(async {
        let node = TestNode::spawn().await;
        let idle = crate::inbound_budget::InboundDeadlines::default().idle;
        assert_eq!(
            stop_code_after(
                &node.transport,
                services::STREAM_MANAGE,
                vec![0],
                idle + Duration::from_secs(1),
                StopSide::Request
            )
            .await,
            Some(RESET_STALLED)
        );
        node.shutdown().await;
    });
}

#[test]
fn an_admitted_body_holds_its_room_until_its_event_is_handled() {
    run(async {
        let a = TestNode::spawn().await;
        let mut b = TestNode::spawn().await;
        super::connect(&a.transport, &b.transport).await;
        let push = super::signed_request(&a.transport, "held");
        let transport = a.transport.clone();
        let target = b.id.clone();
        let _sent =
            p2p::rt::spawn(async move { transport.send_two_stream_request(&target, push).await });
        b.next(|event| matches!(event, TransportEvent::TwoStreamRequest { .. }).then_some(()))
            .await;
        // The lease rides with the event in the dispatch queue; the receiver
        // took the event out, so the room is free again.
        let snapshot = b.transport.inbound_budget().await.unwrap();
        let replication = snapshot
            .iter()
            .find(|class| class.class == "replication")
            .unwrap();
        assert!(replication.held_bytes_high_water > 0);
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// The bare peer opens a stream and never writes its tag, then asks for the
/// node's identity on a second stream: whether that answer came back.
async fn answered_past_a_silent_stream(node: &PincTransport) -> bool {
    let addrs = super::super::addr::socket_addrs(&node.listen_addresses().await.unwrap());
    let target = super::super::addr::node_id(node.local_peer_id()).unwrap();
    let seed = seed();
    edge::testing::edge()
        .spawn_pinned(move || async move {
            let socket = nuclei::Handle::<std::net::UdpSocket>::bind(loopback())
                .await
                .unwrap();
            let local = socket.local_addr().unwrap();
            let ep = pinc::Pinc::builder()
                .seed(&seed)
                .unwrap()
                .alpn(ALPN_MUX)
                .local_addr(local)
                .limits(pinc::Limits {
                    connections: 2,
                    ..pinc::Limits::default()
                })
                .build_io(NucleiIo {
                    socket: Rc::new(socket),
                })
                .unwrap();
            let runner = ep.clone();
            let _run = nuclei::spawn_local(async move {
                let _ = runner.run().await;
            });
            let me = pinc::node_to_string(&ep.id());
            let mut to = pinc::NodeAddr::new(target);
            to.direct = addrs;
            let connection = ep.connect(to, ALPN_MUX).await.unwrap();
            // A stream that promises a ten-byte tag and never sends it.
            let (mut silent, _silent_recv) = connection.open_bi().await.unwrap();
            silent.write_all(&[10]).await.unwrap();
            let (mut send, mut recv) = connection
                .open_bi_tagged(services::STREAM_IDENTITY)
                .await
                .unwrap();
            let request = p2p::message::IdentityRequest::new(me);
            let body = crate::wire::encode(&request).unwrap();
            crate::wire::write_payload(&mut send, &body).await.unwrap();
            send.finish().await.unwrap();
            let answered = p2p::rt::time::timeout(Duration::from_secs(3), async {
                let len = crate::wire::read_length(&mut recv).await.ok()?;
                let mut body = vec![0u8; len];
                recv.read_exact(&mut body).await.ok()?;
                let response: p2p::message::IdentityResponse = crate::wire::decode(body).ok()?;
                Some(
                    response.err_message.as_deref()
                        == Some(p2p::message::IDENTITY_UNCONFIGURED_ERROR),
                )
            })
            .await
            .ok()
            .flatten()
            .unwrap_or(false);
            ep.close().await;
            answered
        })
        .await
        .unwrap()
}

#[test]
fn a_stream_that_never_names_its_tag_does_not_hold_up_the_next() {
    run(async {
        let node = TestNode::spawn().await;
        assert!(answered_past_a_silent_stream(&node.transport).await);
        node.shutdown().await;
    });
}

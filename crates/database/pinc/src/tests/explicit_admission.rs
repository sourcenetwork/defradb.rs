use p2p::rt::oneshot;
use p2p::transport::{P2PTransport, TransportEvent};

use super::admission_peer::{self, Response};
use super::{run, TestNode, IO_TIMEOUT};

async fn probe(response: Response) -> crate::Result<()> {
    let peer = admission_peer::start(response).await;
    let mut node = TestNode::spawn().await;
    let (done, mut result) = oneshot::channel();
    let transport = node.transport.clone();
    let id = peer.id.clone();
    let dial = p2p::rt::spawn(async move {
        let _ = done.send(transport.dial_explicit(&id, vec![peer.address]).await);
    });
    p2p::rt::time::timeout(IO_TIMEOUT, peer.observed)
        .await
        .unwrap()
        .unwrap();
    assert!(futures::poll!(&mut result).is_pending());
    assert!(node.transport.connected_peers().await.unwrap().is_empty());
    while let Some(event) = node.events.try_recv() {
        assert!(
            !matches!(event, TransportEvent::PeerConnected(_)),
            "the dial announced a connection before the application replied"
        );
    }
    peer.release.send(()).unwrap();
    let outcome = p2p::rt::time::timeout(IO_TIMEOUT, result)
        .await
        .unwrap()
        .unwrap();
    dial.await;
    match &outcome {
        Ok(()) => {
            assert!(node
                .transport
                .connected_peers()
                .await
                .unwrap()
                .contains(&peer.id));
        }
        Err(_) => {
            assert!(node.transport.connected_peers().await.unwrap().is_empty());
            while let Some(event) = node.events.try_recv() {
                assert!(!matches!(event, TransportEvent::PeerConnected(_)));
            }
        }
    }
    node.shutdown().await;
    peer.finish.send(()).unwrap();
    peer.task.await.unwrap();
    outcome
}

#[test]
fn an_explicit_dial_waits_for_a_real_application_reply() {
    run(async { probe(Response::Valid).await.unwrap() });
}

#[test]
fn a_close_while_the_connected_event_waits_does_not_fail_the_admitted_dial() {
    run(async {
        let peer = admission_peer::start(Response::Valid).await;
        let (events, queued) = p2p::sync::dispatch_queue(1);
        let marker = p2p::transport::PeerId::new("queue-marker".into());
        events
            .send(TransportEvent::PeerConnected(marker.clone()))
            .await
            .unwrap();
        let config = crate::PincEndpointConfig::new(super::seeds(), super::loopback());
        let (transport, mut queued, _, task) = crate::endpoint::spawn_endpoint_with_events(
            config,
            edge::testing::edge(),
            events,
            queued,
        )
        .await
        .unwrap();
        let dialing = transport.clone();
        let id = peer.id.clone();
        let (done, mut result) = oneshot::channel();
        let dial = p2p::rt::spawn(async move {
            let _ = done.send(dialing.dial_explicit(&id, vec![peer.address]).await);
        });
        p2p::rt::time::timeout(IO_TIMEOUT, peer.observed)
            .await
            .unwrap()
            .unwrap();
        peer.release.send(()).unwrap();
        transport
            .poll_until_connected(&peer.id, IO_TIMEOUT)
            .await
            .unwrap();
        assert!(futures::poll!(&mut result).is_pending());

        // Keep the connected event blocked until the same session has closed.
        let disconnecting = transport.clone();
        let id = peer.id.clone();
        let disconnect =
            p2p::rt::spawn(async move { disconnecting.disconnect(&id).await.unwrap() });
        p2p::rt::time::timeout(IO_TIMEOUT, peer.closed)
            .await
            .unwrap()
            .unwrap();
        assert!(futures::poll!(&mut result).is_pending());
        let mut connected = false;
        let mut disconnected = false;
        p2p::rt::time::timeout(IO_TIMEOUT, async {
            while !connected || !disconnected {
                match queued.recv().await.unwrap() {
                    TransportEvent::PeerConnected(id) if id == peer.id => connected = true,
                    TransportEvent::PeerDisconnected(id) if id == peer.id => disconnected = true,
                    TransportEvent::PeerConnected(id) => assert_eq!(id, marker),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        let outcome = p2p::rt::time::timeout(IO_TIMEOUT, result)
            .await
            .unwrap()
            .unwrap();
        dial.await;
        disconnect.await;
        transport.shutdown().await.unwrap();
        task.await.unwrap();
        peer.finish.send(()).unwrap();
        peer.task.await.unwrap();
        outcome.unwrap();
    });
}

#[test]
fn a_refused_explicit_dial_announces_no_connection() {
    run(async {
        let error = probe(Response::Close(pinc::DENIED)).await.unwrap_err();
        assert!(matches!(
            error,
            crate::Error::P2p(p2p::Error::Unauthorized(_))
        ));
    });
}

#[test]
fn a_closed_probe_is_not_reported_as_an_admission_denial() {
    run(async {
        let error = probe(Response::Close(37)).await.unwrap_err();
        assert!(matches!(error, crate::Error::P2p(p2p::Error::Transport(_))));
    });
}

#[test]
fn a_malformed_probe_does_not_announce_a_connection() {
    run(async {
        let error = probe(Response::Malformed).await.unwrap_err();
        assert!(matches!(error, crate::Error::P2p(p2p::Error::Codec(_))));
    });
}

#[test]
fn an_unsupported_probe_version_does_not_announce_a_connection() {
    run(async {
        let error = probe(Response::UnsupportedVersion).await.unwrap_err();
        assert!(matches!(error, crate::Error::P2p(p2p::Error::Codec(_))));
    });
}

/// Dial `peer` once and admit it, then dial it again over the held link and
/// return that second dial's outcome.
async fn redial_held_link(
    second: Response,
) -> (TestNode, admission_peer::AdmissionPeer, crate::Result<()>) {
    let peer = admission_peer::start_sequence(vec![Response::Valid, second]).await;
    let mut node = TestNode::spawn().await;
    let transport = node.transport.clone();
    let id = peer.id.clone();
    let address = peer.address.clone();
    let first = p2p::rt::spawn(async move { transport.dial_explicit(&id, vec![address]).await });
    let mut peer = peer;
    p2p::rt::time::timeout(IO_TIMEOUT, &mut peer.observed)
        .await
        .unwrap()
        .unwrap();
    let (release, _) = oneshot::channel();
    std::mem::replace(&mut peer.release, release)
        .send(())
        .unwrap();
    first.await.unwrap();
    assert!(node
        .transport
        .connected_peers()
        .await
        .unwrap()
        .contains(&peer.id));
    while node.events.try_recv().is_some() {}
    let outcome = p2p::rt::time::timeout(
        IO_TIMEOUT,
        node.transport
            .dial_explicit(&peer.id, vec![peer.address.clone()]),
    )
    .await
    .unwrap();
    (node, peer, outcome)
}

#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.pinc_inbound_refused")]
fn a_refused_probe_on_a_held_link_closes_it() {
    run(async {
        let (mut node, peer, outcome) = redial_held_link(Response::Close(pinc::DENIED)).await;
        assert!(matches!(
            outcome,
            Err(crate::Error::P2p(p2p::Error::Unauthorized(_)))
        ));
        let disconnected = p2p::rt::time::timeout(IO_TIMEOUT, async {
            loop {
                if let Some(TransportEvent::PeerDisconnected(id)) = node.events.recv().await {
                    return id;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(disconnected, peer.id);
        assert!(node.transport.connected_peers().await.unwrap().is_empty());
        node.shutdown().await;
        peer.finish.send(()).unwrap();
        peer.task.await.unwrap();
    });
}

#[test]
#[mantra_macros::req_test("defra.net.peers.sticky_disconnect.pinc_inbound_refused")]
fn a_failed_probe_on_a_held_link_keeps_it() {
    run(async {
        let (mut node, peer, outcome) = redial_held_link(Response::Malformed).await;
        assert!(matches!(
            outcome,
            Err(crate::Error::P2p(p2p::Error::Codec(_)))
        ));
        assert!(node
            .transport
            .connected_peers()
            .await
            .unwrap()
            .contains(&peer.id));
        while let Some(event) = node.events.try_recv() {
            assert!(!matches!(event, TransportEvent::PeerDisconnected(_)));
        }
        node.shutdown().await;
        peer.finish.send(()).unwrap();
        peer.task.await.unwrap();
    });
}

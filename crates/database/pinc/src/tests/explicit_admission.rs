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

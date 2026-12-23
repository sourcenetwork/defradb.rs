//! Identity from the shared seed, records, dial by id, and peer identity
//! lookups.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::FutureExt as _;
use zeroize::Zeroizing;

use super::{connect, loopback, run, seed, signed_request, TestNode, IO_TIMEOUT};
use crate::command::{Command, KnownIdentity};
use crate::fetch_stats::FetchStats;
use crate::services;
use crate::topics::PublishCounters;
use crate::transport::IDENTITY_DEADLINE;
use crate::{PincEndpointConfig, PincPeerIdentityResolver, PincTransport};
use p2p::access::ReplicatorRegistry;
use p2p::message::{IdentityResponse, PushLogReply};
use p2p::peer_identity::PeerIdentityResolver as _;
use p2p::rt::{mpsc, oneshot};
use p2p::signing::sign_with_transport;
use p2p::transport::{P2PTransport, PeerId, TransportEvent};

#[test]
fn the_peer_id_is_the_hex_of_the_seed_public_key_and_signatures_verify() {
    run(async {
        let seed = seed();
        let expected = ed25519_dalek::SigningKey::from_bytes(&seed).verifying_key();
        let node = TestNode::with_config(PincEndpointConfig::new(seed, loopback())).await;
        assert_eq!(node.id.as_str(), hex::encode(expected.to_bytes()));
        assert_eq!(node.transport.local_public_key_proto(), expected.to_bytes());
        let signature = node.transport.sign(b"message").unwrap();
        let signature = ed25519_dalek::Signature::from_slice(&signature).unwrap();
        expected.verify_strict(b"message", &signature).unwrap();
        node.shutdown().await;
    });
}

/// Every connection carries each side's signed record, and the peer keeps it:
/// that record is what lets it dial this node by id later.
#[test]
fn a_peer_reads_the_record_another_sent_on_the_connection() {
    run(async {
        let a = TestNode::spawn().await;
        let b = TestNode::spawn().await;
        connect(&a.transport, &b.transport).await;
        let record = p2p::rt::time::timeout(IO_TIMEOUT, async {
            loop {
                if let Some(record) = a.transport.record(&b.id).await.unwrap() {
                    return record;
                }
                p2p::rt::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("b's record reaches a on the connection");
        assert!(!record.is_empty(), "b's record crossed the connection");
        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn a_peer_seen_once_is_dialed_by_id_alone() {
    run(async {
        let a = TestNode::spawn().await;
        let b = TestNode::spawn().await;
        connect(&a.transport, &b.transport).await;
        a.transport.disconnect(&b.id).await.unwrap();
        p2p::rt::time::timeout(IO_TIMEOUT, async {
            while a.transport.connected_peers().await.unwrap().contains(&b.id) {
                p2p::rt::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        // An explicit dial, as `ConnectPeers` sends: it lifts the disconnect.
        a.transport.dial_explicit(&b.id, Vec::new()).await.unwrap();
        a.transport
            .poll_until_connected(&b.id, IO_TIMEOUT)
            .await
            .unwrap();
        a.shutdown().await;
        b.shutdown().await;
    });
}

#[test]
fn an_unknown_peer_cannot_be_dialed_by_id() {
    run(async {
        let a = TestNode::spawn().await;
        let stranger = PeerId::new(hex::encode([7u8; 32]));
        assert!(a.transport.dial(&stranger, Vec::new()).await.is_err());
        a.shutdown().await;
    });
}

#[test]
fn path_info_and_network_change() {
    run(async {
        let a = TestNode::spawn().await;
        let b = TestNode::spawn().await;
        connect(&a.transport, &b.transport).await;
        let info = a.transport.peer_connection(&b.id).await.unwrap().unwrap();
        assert_eq!(info.path, "direct");
        assert_eq!(info.dialed_by_us, Some(true));
        assert!(info.remote_address.is_some());
        a.transport.network_change().await.unwrap();
        assert!(a.transport.connected_peers().await.unwrap().contains(&b.id));
        a.shutdown().await;
        b.shutdown().await;
    });
}

/// A fresh node identity, as a node is configured with.
fn node_identity() -> (Arc<identity::RawIdentity>, identity::Did) {
    let raw = identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
    let did = identity::Identity::did(&raw).unwrap();
    (Arc::new(raw), did)
}

async fn node_with(seed: Zeroizing<[u8; 32]>, identity: Arc<identity::RawIdentity>) -> TestNode {
    let mut config = PincEndpointConfig::new(seed, loopback());
    config.node_identity = Some(identity);
    TestNode::with_config(config).await
}

async fn disconnected(node: &mut TestNode, from: &PeerId) {
    node.next(|event| match event {
        TransportEvent::PeerDisconnected(peer) if peer == *from => Some(()),
        _ => None,
    })
    .await;
}

/// A lookup's answer lasts as long as the connection it was proved over: a
/// peer that restarts with the same peer key and a new node identity answers
/// with its new DID, never the one its closed connection proved, and a peer
/// with no identity answers `None`.
#[test]
fn a_peer_identity_lookup_is_fresh_per_connection_and_a_peer_without_one_is_none() {
    run(async {
        let mut a = TestNode::spawn().await;
        let resolver = PincPeerIdentityResolver::new(a.transport.clone());
        let b_seed = seed();
        let (first, first_did) = node_identity();
        let b = node_with(b_seed.clone(), first).await;
        connect(&a.transport, &b.transport).await;
        assert_eq!(
            a.transport.get_peer_identity(&b.id).await.unwrap(),
            Some(first_did.clone())
        );
        assert_eq!(resolver.resolve(&b.id).await, Some(first_did));

        let b_id = b.id.clone();
        b.shutdown().await;
        disconnected(&mut a, &b_id).await;
        let (second, second_did) = node_identity();
        let b = node_with(b_seed, second).await;
        assert_eq!(b.id, b_id, "the same peer key is the same peer");
        connect(&a.transport, &b.transport).await;
        assert_eq!(
            a.transport.get_peer_identity(&b.id).await.unwrap(),
            Some(second_did.clone())
        );
        assert_eq!(resolver.resolve(&b.id).await, Some(second_did));

        let c = TestNode::spawn().await;
        connect(&a.transport, &c.transport).await;
        assert_eq!(a.transport.get_peer_identity(&c.id).await.unwrap(), None);
        assert_eq!(resolver.resolve(&c.id).await, None);
        a.shutdown().await;
        b.shutdown().await;
        c.shutdown().await;
    });
}

/// A peer that never answers an identity request releases its caller with
/// `None` once `IDENTITY_DEADLINE` passes, and the next request the peer
/// answers still resolves.
#[test]
fn a_stalled_identity_request_releases_its_caller_and_later_ones_resolve() {
    run(async {
        let (commands, mut inbox) = mpsc::channel(4);
        let (running, stopped) = oneshot::channel::<()>();
        let transport = PincTransport::new(
            (commands, stopped.shared()),
            &seed(),
            Arc::new(ReplicatorRegistry::new()),
            Arc::new(PublishCounters::default()),
            Arc::new(FetchStats::default()),
        );
        let (peer_identity, did) = node_identity();
        let token = identity::new_token(
            peer_identity.as_ref(),
            Duration::from_secs(3600),
            Some(transport.local_peer_id().to_string()),
            None,
        )
        .unwrap();
        let body = crate::wire::encode(&IdentityResponse::success("challenge", token)).unwrap();
        // The first challenge is held and never answered; the second is.
        let peer = p2p::rt::spawn(async move {
            let mut held = Vec::new();
            for answer in [false, true] {
                let Command::Request { tag, reply, .. } =
                    super::next_uncached(&mut inbox).await.expect("a challenge")
                else {
                    panic!("the identity challenge is a request");
                };
                assert_eq!(tag, services::STREAM_IDENTITY);
                match answer {
                    true => reply.send(Ok(body.clone())).ok().unwrap_or_default(),
                    false => held.push(reply),
                }
            }
            held
        });
        let resolver = PincPeerIdentityResolver::new(transport);
        let remote = PeerId::new(hex::encode([9u8; 32]));

        let started = Instant::now();
        let stalled =
            p2p::rt::time::timeout(IDENTITY_DEADLINE + IO_TIMEOUT, resolver.resolve(&remote))
                .await
                .expect("the stalled request releases its caller at the identity deadline");
        assert_eq!(stalled, None);
        assert!(started.elapsed() >= IDENTITY_DEADLINE);

        let resolved = p2p::rt::time::timeout(IO_TIMEOUT, resolver.resolve(&remote))
            .await
            .expect("a later request is answered");
        assert_eq!(resolved, Some(did));
        // The held challenge is let go only now, after both lookups.
        let held = peer.await;
        assert_eq!(held.len(), 1);
        drop(running);
    });
}

/// A peer proves its identity once per connection: the answer is kept on the
/// connection it was asked over, and a lookup the endpoint answers from it
/// sends no challenge.
#[test]
fn a_proved_identity_is_kept_on_its_connection_and_asked_once() {
    run(async {
        let (commands, mut inbox) = mpsc::channel(4);
        let (running, stopped) = oneshot::channel::<()>();
        let transport = PincTransport::new(
            (commands, stopped.shared()),
            &seed(),
            Arc::new(ReplicatorRegistry::new()),
            Arc::new(PublishCounters::default()),
            Arc::new(FetchStats::default()),
        );
        let (peer_identity, did) = node_identity();
        let token = identity::new_token(
            peer_identity.as_ref(),
            Duration::from_secs(3600),
            Some(transport.local_peer_id().to_string()),
            None,
        )
        .unwrap();
        let body = crate::wire::encode(&IdentityResponse::success("challenge", token)).unwrap();
        let proved = did.clone();
        let endpoint = p2p::rt::spawn(async move {
            let mut challenges = 0;
            let mut kept: Option<Option<identity::Did>> = None;
            for _ in 0..4 {
                match inbox.recv().await.expect("a command") {
                    Command::KnownIdentity { reply, .. } => {
                        let known = match kept.clone() {
                            Some(did) => KnownIdentity::Proved(did),
                            None => KnownIdentity::Unproved { link: 7 },
                        };
                        reply.send(Ok(known)).ok().unwrap_or_default();
                    }
                    Command::Request { tag, reply, .. } => {
                        assert_eq!(tag, services::STREAM_IDENTITY);
                        challenges += 1;
                        reply.send(Ok(body.clone())).ok().unwrap_or_default();
                    }
                    Command::RememberIdentity { link, did, .. } => {
                        assert_eq!(link, 7, "kept on the connection it was asked over");
                        assert_eq!(did.as_ref(), Some(&proved));
                        kept = Some(did);
                    }
                    _ => panic!("an identity lookup sends nothing else"),
                }
            }
            challenges
        });
        let remote = PeerId::new(hex::encode([9u8; 32]));
        assert_eq!(
            transport.get_peer_identity(&remote).await.unwrap(),
            Some(did.clone())
        );
        assert_eq!(
            transport.get_peer_identity(&remote).await.unwrap(),
            Some(did)
        );
        assert_eq!(endpoint.await, 1, "the second lookup sends no challenge");
        drop(running);
    });
}

/// A node under replication load answers identity requests over the
/// connection that replaced a dropped one, with no restart.
#[test]
fn identity_requests_resolve_after_a_reconnect_under_load() {
    run(async {
        let mut a = TestNode::spawn().await;
        let (b_identity, b_did) = node_identity();
        let b = node_with(seed(), b_identity).await;
        connect(&a.transport, &b.transport).await;
        let b_id = b.id.clone();
        let b_transport = b.transport.clone();

        // b acks every push it receives until it stops.
        let responder = p2p::rt::spawn(async move {
            let mut b = b;
            while let Some(event) = b.events.recv().await {
                if let TransportEvent::TwoStreamRequest {
                    request,
                    token: Some(token),
                    ..
                } = event
                {
                    let mut reply = PushLogReply::success(&request.message_id);
                    sign_with_transport(&b.transport, &mut reply).unwrap();
                    // A push whose sender went away with the drop has no one to ack.
                    b.transport.send_pushlog_response(token, reply).await.ok();
                }
            }
            b.task.await.unwrap();
        });
        // a pushes to b without pause, before, across and after the drop.
        let reconnected = Arc::new(AtomicBool::new(false));
        let acked_after = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let load = {
            let transport = a.transport.clone();
            let target = b_id.clone();
            let (reconnected, acked_after, stop) = (
                Arc::clone(&reconnected),
                Arc::clone(&acked_after),
                Arc::clone(&stop),
            );
            p2p::rt::spawn(async move {
                let mut sent = 0usize;
                while !(stop.load(Ordering::Acquire) && acked_after.load(Ordering::Acquire) > 0) {
                    sent += 1;
                    let request = signed_request(&transport, &format!("load-{sent}"));
                    let acked = transport.send_two_stream_request(&target, request).await;
                    if acked.is_ok() && reconnected.load(Ordering::Acquire) {
                        acked_after.fetch_add(1, Ordering::AcqRel);
                    }
                }
            })
        };

        assert_eq!(
            a.transport.get_peer_identity(&b_id).await.unwrap(),
            Some(b_did.clone())
        );
        a.transport.disconnect(&b_id).await.unwrap();
        disconnected(&mut a, &b_id).await;
        a.transport
            .dial_explicit(&b_id, b_transport.listen_addresses().await.unwrap())
            .await
            .unwrap();
        a.transport
            .poll_until_connected(&b_id, IO_TIMEOUT)
            .await
            .unwrap();
        reconnected.store(true, Ordering::Release);
        for _ in 0..8 {
            let did = p2p::rt::time::timeout(IO_TIMEOUT, a.transport.get_peer_identity(&b_id))
                .await
                .expect("an identity request is answered after the reconnect")
                .unwrap();
            assert_eq!(did, Some(b_did.clone()));
        }
        stop.store(true, Ordering::Release);
        p2p::rt::time::timeout(IO_TIMEOUT, load)
            .await
            .expect("pushes are acked over the new connection");
        assert!(acked_after.load(Ordering::Acquire) > 0);
        b_transport.shutdown().await.unwrap();
        responder.await;
        a.shutdown().await;
    });
}

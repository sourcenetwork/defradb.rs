use super::*;

#[nuclei::test(threads = 0)]
async fn two_stream_registered_replicator_keeps_trust_without_a_carrier_flag() {
    let replicators = Arc::new(ReplicatorRegistry::new());
    let peer_state = Arc::new(PeerStateTracker::new());
    let peer = random_peer_id();
    replicators.add_replicator("collection1", peer.as_str());
    let (coordinator, mut events) =
        create_test_coordinator(AccessMode::Controlled, replicators, peer_state);
    coordinator
        .handle_transport_event(two_stream_event(peer.clone(), "collection1", false))
        .await
        .unwrap();
    match recv_complete_pushlog(&coordinator, &mut events).await {
        SyncEvent::DagReady {
            sender_peer,
            is_explicit_replicator,
            ..
        } => {
            assert_eq!(sender_peer.as_deref(), Some(peer.as_str()));
            assert!(is_explicit_replicator);
        }
        other => panic!("expected DagReady, got {other:?}"),
    }
}

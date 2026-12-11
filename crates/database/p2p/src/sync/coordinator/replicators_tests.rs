//! The ordering between a replicator change's live record and the collection
//! topics it adds or cleans up. Modelled in
//! `proofs/tla/ReplicatorSubscriptionFence.tla`.

use super::access_tests::testing::{coordinator, NoopTransport};
use crate::transport::PeerId;
use crate::ReplicatorInfo;

fn users(peer: &PeerId) -> ReplicatorInfo {
    ReplicatorInfo::from_raw(peer.to_string(), vec!["users".into()], vec![])
}

/// A removal commits and applies while an add waits between applying its live
/// record and subscribing: the topic the add would install belongs to a
/// collection its superseded record no longer names, so it must not stay
/// subscribed and the add must not report it.
#[nuclei::test]
async fn an_add_does_not_subscribe_a_collection_a_newer_removal_took_away() {
    let (transport, hook) = NoopTransport::new().hold_subscribes();
    let peer = PeerId::new("remote-peer".to_string());
    let coordinator = coordinator(transport.clone()).await;
    let peer_for_removal = peer.clone();
    let coordinator_for_removal = &coordinator;

    let add = coordinator.create_replicator_info_at(&peer, users(&peer), true, 1);
    let removal = async {
        assert!(
            hook.wait_until_arrived().await,
            "the add never reached its subscribe"
        );
        coordinator_for_removal
            .replace_replicator_info_at(&peer_for_removal, None, 2, &["users".into()])
            .await
            .unwrap();
        hook.release();
    };
    let (result, ()) = futures::future::join(add, removal).await;
    let result = result.unwrap();

    assert!(
        result.subscribed.is_empty(),
        "the add reported a subscription its superseded record no longer justifies"
    );
    assert!(
        transport.subscribed_topic_strings().is_empty(),
        "a topic stayed subscribed after a newer removal took its collection away"
    );
}

/// An add applies while the orphan cleanup of an older removal waits in its
/// unsubscribe: the cleanup reads the registry again after that unsubscribe
/// commits, finds the add's collection, and puts the topic back.
#[nuclei::test]
async fn an_orphan_cleanup_restores_a_topic_a_newer_add_registered_for() {
    let (transport, hook) = NoopTransport::new().hold_unsubscribes();
    let peer = PeerId::new("remote-peer".to_string());
    let coordinator = coordinator(transport.clone()).await;

    coordinator
        .create_replicator_info_at(&peer, users(&peer), true, 1)
        .await
        .unwrap();
    assert_eq!(transport.subscribed_topic_strings(), vec!["users"]);

    let peer_for_add = peer.clone();
    let removed = vec!["users".to_string()];
    let removal = coordinator.replace_replicator_info_at(&peer, None, 2, &removed);
    let add = async {
        assert!(
            hook.wait_until_arrived().await,
            "the cleanup never reached its unsubscribe"
        );
        coordinator
            .create_replicator_info_at(&peer_for_add, users(&peer_for_add), true, 3)
            .await
            .unwrap();
        hook.release();
    };
    let (removal, ()) = futures::future::join(removal, add).await;
    removal.unwrap();

    assert_eq!(
        transport.subscribed_topic_strings(),
        vec!["users"],
        "an orphan cleanup left a collection a live replicator names unsubscribed"
    );
    assert!(coordinator
        .replicators()
        .names_collection_at("users", peer.as_str(), 3));
}

/// An add that does not auto-subscribe applies while the orphan cleanup of an
/// older removal waits in its unsubscribe of a collection nobody subscribed:
/// the cleanup removed nothing, so it has nothing to put back, and the
/// collection stays unsubscribed live and across a restart.
#[nuclei::test]
async fn an_orphan_cleanup_does_not_subscribe_a_collection_nobody_subscribed() {
    let (transport, hook) = NoopTransport::new().hold_unsubscribes();
    let first = PeerId::new("first-peer".to_string());
    let second = PeerId::new("second-peer".to_string());
    let coordinator = coordinator(transport.clone()).await;

    coordinator
        .create_replicator_info_at(&first, users(&first), false, 1)
        .await
        .unwrap();
    assert!(transport.subscribed_topic_strings().is_empty());

    let removed = vec!["users".to_string()];
    let removal = coordinator.replace_replicator_info_at(&first, None, 2, &removed);
    let add = async {
        assert!(
            hook.wait_until_arrived().await,
            "the cleanup never reached its unsubscribe"
        );
        coordinator
            .create_replicator_info_at(&second, users(&second), false, 1)
            .await
            .unwrap();
        hook.release();
    };
    let (removal, ()) = futures::future::join(removal, add).await;
    removal.unwrap();

    let desired = coordinator.get_subscribed_collections().await.unwrap();
    assert!(
        transport.subscribed_topic_strings().is_empty() && desired.is_empty(),
        "an orphan cleanup subscribed a collection nobody subscribed: topics={:?} desired={desired:?}",
        transport.subscribed_topic_strings()
    );
}

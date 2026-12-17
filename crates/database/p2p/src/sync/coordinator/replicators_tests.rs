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
            .replace_replicator_info_at(&peer_for_removal, None, Vec::new(), 2, &["users".into()])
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
/// commits, finds the add's collection, and puts the subscription back. The
/// add does not auto-subscribe, as pinc's adds do not, so the cleanup's
/// re-check is the only step that can restore it.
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
    let removal = coordinator.replace_replicator_info_at(&peer, None, Vec::new(), 2, &removed);
    let add = async {
        assert!(
            hook.wait_until_arrived().await,
            "the cleanup never reached its unsubscribe"
        );
        coordinator
            .create_replicator_info_at(&peer_for_add, users(&peer_for_add), false, 3)
            .await
            .unwrap();
        hook.release();
    };
    let (removal, ()) = futures::future::join(removal, add).await;
    removal.unwrap();

    let desired = coordinator.get_subscribed_collections().await.unwrap();
    assert_eq!(
        (transport.subscribed_topic_strings(), desired),
        (vec!["users".to_string()], vec!["users".to_string()]),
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
    let removal = coordinator.replace_replicator_info_at(&first, None, Vec::new(), 2, &removed);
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

/// An add that auto-subscribes waits in its subscribe while a newer removal of
/// its peer applies. Another peer still names the collection, so undoing the
/// superseded add's subscription must not take the shared topic away.
#[nuclei::test]
async fn undoing_a_superseded_subscription_keeps_a_topic_another_replicator_names() {
    let (transport, hook) = NoopTransport::new().hold_subscribes();
    let held = PeerId::new("held-peer".to_string());
    let other = PeerId::new("other-peer".to_string());
    let coordinator = coordinator(transport.clone()).await;

    let add = coordinator.create_replicator_info_at(&held, users(&held), true, 1);
    let meanwhile = async {
        assert!(
            hook.wait_until_arrived().await,
            "the add never reached its subscribe"
        );
        coordinator
            .create_replicator_info_at(&other, users(&other), false, 1)
            .await
            .unwrap();
        coordinator
            .replace_replicator_info_at(&held, None, Vec::new(), 2, &["users".into()])
            .await
            .unwrap();
        hook.release();
    };
    let (result, ()) = futures::future::join(add, meanwhile).await;
    result.unwrap();

    let desired = coordinator.get_subscribed_collections().await.unwrap();
    assert_eq!(
        (transport.subscribed_topic_strings(), desired),
        (vec!["users".to_string()], vec!["users".to_string()]),
        "undoing a superseded add's subscription dropped a topic another replicator names"
    );
}

/// The orphan cleanup deletes a durable subscription whose topic the transport
/// does not hold, as after a join that failed, while an add that does not
/// auto-subscribe registers the collection. The transport removed nothing, but
/// the cleanup took the subscription away, so it puts it back.
#[nuclei::test]
async fn an_orphan_cleanup_restores_a_subscription_whose_topic_was_not_joined() {
    let (transport, hook) = NoopTransport::new().hold_unsubscribes();
    let first = PeerId::new("first-peer".to_string());
    let second = PeerId::new("second-peer".to_string());
    let coordinator = coordinator(transport.clone()).await;

    coordinator
        .create_replicator_info_at(&first, users(&first), false, 1)
        .await
        .unwrap();
    coordinator.subscribe_collection("users").await.unwrap();
    transport.forget_topics();

    let removed = vec!["users".to_string()];
    let removal = coordinator.replace_replicator_info_at(&first, None, Vec::new(), 2, &removed);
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

    assert_eq!(
        coordinator.get_subscribed_collections().await.unwrap(),
        vec!["users".to_string()],
        "an orphan cleanup dropped a subscription a newer add registered for \
         because the transport held no topic"
    );
}

/// The orphan cleanup of one removal finds an add's peer after its unsubscribe
/// and is about to restore the subscription when a removal of that peer
/// applies and finishes its own cleanup. The restore must not leave behind a
/// subscription no live replicator names.
#[nuclei::test]
async fn an_orphan_cleanup_does_not_restore_after_the_last_replicator_is_removed() {
    let (transport, unsubscribe) = NoopTransport::new().hold_unsubscribes();
    // Call 0 is the first cleanup's orphan check, call 1 its re-check.
    let (transport, recheck) = transport.hold_list_replicators_call(1);
    let first = PeerId::new("first-peer".to_string());
    let second = PeerId::new("second-peer".to_string());
    let coordinator = coordinator(transport.clone()).await;

    coordinator
        .create_replicator_info_at(&first, users(&first), false, 1)
        .await
        .unwrap();
    coordinator.subscribe_collection("users").await.unwrap();

    let removed = vec!["users".to_string()];
    let removal = coordinator.replace_replicator_info_at(&first, None, Vec::new(), 2, &removed);
    let meanwhile = async {
        assert!(
            unsubscribe.wait_until_arrived().await,
            "the cleanup never reached its unsubscribe"
        );
        coordinator
            .create_replicator_info_at(&second, users(&second), false, 1)
            .await
            .unwrap();
        unsubscribe.release();
        assert!(
            recheck.wait_until_arrived().await,
            "the cleanup never read the registry again"
        );
        coordinator
            .replace_replicator_info_at(&second, None, Vec::new(), 2, &removed)
            .await
            .unwrap();
        recheck.release();
    };
    let (removal, ()) = futures::future::join(removal, meanwhile).await;
    removal.unwrap();

    let desired = coordinator.get_subscribed_collections().await.unwrap();
    assert!(
        transport.subscribed_topic_strings().is_empty() && desired.is_empty(),
        "an orphan cleanup restored a subscription after the last replicator was removed: \
         topics={:?} desired={desired:?}",
        transport.subscribed_topic_strings()
    );
}

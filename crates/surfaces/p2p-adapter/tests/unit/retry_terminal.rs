//! A retry marker whose document is gone from this node has a terminal state:
//! the sweep that loads it discharges it instead of failing on it every pass.

use super::tests::FakeTransport;
use crate::{DbTransportDocPusher, TransportDocPusher};
use defra_core::RequestContext;
use p2p::transport::PeerId;
use query::DocMutator;
use std::sync::{atomic::Ordering, Arc};

enum Vanish {
    Purge,
    Truncate,
}

/// The markers left for a replicator after one due sweep, once the marked
/// document has left this node by `vanish`.
async fn markers_after_sweep(vanish: Vanish) -> Vec<String> {
    let db = Arc::new(db::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
    db.set_network(edge::testing::edge());
    let context = defra_core::RequestContext::ambient();
    db.add_collection(&context, "type Users { name: String }")
        .await
        .unwrap();
    let collection_id = db
        .get_collections_as(
            &context,
            &db::CollectionSelector::with_names(vec!["Users".into()]),
        )
        .await
        .unwrap()
        .remove(0)
        .collection_id;
    let created = db::AutoCommitMutator::new(db.clone())
        .create(
            "Users",
            document::Document::from_json_str(
                r#"{"name":"Alice"}"#,
                db.get_collection("Users").unwrap().unwrap().schema_arc(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let doc_id = created.doc_id.to_string();
    let peer = PeerId::new("remote-peer".into());
    let transport = FakeTransport::new(Some(vec![peer.clone()]));
    let blockstore = Arc::new(blockstore::DefraBlockstore::new(db.store().clone(), true));
    let (coordinator, _events) = p2p::sync::SyncCoordinator::new(
        transport.clone(),
        blockstore,
        p2p::network::Network::on(edge::testing::edge()),
        p2p::sync::SyncConfig::default(),
    )
    .await
    .unwrap();
    let pusher = DbTransportDocPusher::new(
        db.clone(),
        transport.clone(),
        coordinator.head_hint_car_authority(),
    );
    pusher
        .persist_replicator_info(&p2p::ReplicatorInfo::from_raw(
            peer.as_str().to_string(),
            vec![collection_id.clone()],
            Vec::new(),
        ))
        .await
        .unwrap();
    let peerstore = storage::stores::Peerstore::new(db.store().clone());
    peerstore
        .observe_push_head(peer.as_str(), &doc_id, &collection_id)
        .await
        .unwrap();
    match vanish {
        Vanish::Purge => {
            db.purge_by_doc_ids("Users", std::slice::from_ref(&created.doc_id), None)
                .await
                .unwrap();
        }
        Vanish::Truncate => db
            .truncate_collection_as(&RequestContext::ambient(), "Users", None)
            .await
            .unwrap(),
    }

    let pusher: Arc<dyn TransportDocPusher> = Arc::new(pusher);
    crate::retry::run_retry_pass(&peerstore, &transport, &pusher, None, true).await;

    assert_eq!(transport.sends.load(Ordering::SeqCst), 0);
    peerstore
        .get_retry_documents(peer.as_str())
        .await
        .unwrap()
        .into_iter()
        .map(|marker| marker.doc_id)
        .collect()
}

#[nuclei::test]
async fn purged_doc_marker_is_cleared_by_sweep() {
    let left = markers_after_sweep(Vanish::Purge).await;
    assert!(
        left.is_empty(),
        "the marker of a purged document survived a due sweep: {left:?}"
    );
}

#[nuclei::test]
async fn truncated_doc_marker_is_cleared_by_sweep() {
    let left = markers_after_sweep(Vanish::Truncate).await;
    assert!(
        left.is_empty(),
        "the marker of a truncated document survived a due sweep: {left:?}"
    );
}

/// A marker selected before its peer was denied is discharged, not sent under
/// an invented empty replicator, when its stored replicator is gone.
#[nuclei::test]
#[mantra_macros::req_test("defra.node.p2p_peer_admission")]
async fn a_marker_without_a_stored_replicator_is_cleared_without_sending() {
    let db = Arc::new(db::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
    db.set_network(edge::testing::edge());
    let context = defra_core::RequestContext::ambient();
    db.add_collection(&context, "type Users { name: String }")
        .await
        .unwrap();
    let collection_id = db
        .get_collections_as(
            &context,
            &db::CollectionSelector::with_names(vec!["Users".into()]),
        )
        .await
        .unwrap()
        .remove(0)
        .collection_id;
    let created = db::AutoCommitMutator::new(db.clone())
        .create(
            "Users",
            document::Document::from_json_str(
                r#"{"name":"Alice"}"#,
                db.get_collection("Users").unwrap().unwrap().schema_arc(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let doc_id = created.doc_id.to_string();
    let peer = PeerId::new("remote-peer".into());
    let transport = FakeTransport::new(Some(vec![peer.clone()]));
    let blockstore = Arc::new(blockstore::DefraBlockstore::new(db.store().clone(), true));
    let (coordinator, _events) = p2p::sync::SyncCoordinator::new(
        transport.clone(),
        blockstore,
        p2p::network::Network::on(edge::testing::edge()),
        p2p::sync::SyncConfig::default(),
    )
    .await
    .unwrap();
    let pusher = DbTransportDocPusher::new(
        db.clone(),
        transport.clone(),
        coordinator.head_hint_car_authority(),
    );
    pusher
        .persist_replicator_info(&p2p::ReplicatorInfo::from_raw(
            peer.as_str().to_string(),
            vec![collection_id.clone()],
            Vec::new(),
        ))
        .await
        .unwrap();
    let peerstore = storage::stores::Peerstore::new(db.store().clone());
    let generation = peerstore
        .observe_push_head_with_generation(peer.as_str(), &doc_id, &collection_id)
        .await
        .unwrap()
        .unwrap();
    peerstore.delete_replicator(peer.as_str()).await.unwrap();

    pusher
        .retry_doc(&peer, &doc_id, &collection_id, generation)
        .await
        .unwrap();

    assert_eq!(transport.sends.load(Ordering::SeqCst), 0);
    assert!(peerstore
        .get_retry_documents(peer.as_str())
        .await
        .unwrap()
        .is_empty());
}

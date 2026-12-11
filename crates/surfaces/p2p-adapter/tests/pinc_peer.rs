//! The pinc peer's startup and shutdown contracts.
#![cfg(feature = "pinc")]

use std::sync::Arc;
use std::time::Duration;

use defra_p2p_adapter::{PincPeer, PincPeerConfig, TransportPeerId};
use defra_pinc::PincEndpointConfig;
use serde_json::json;
use storage::RegolithStore;

async fn start_peer(
    store: Arc<RegolithStore>,
    strict: bool,
) -> std::sync::Arc<PincPeer<RegolithStore>> {
    start_peer_with_bus(store, strict, Arc::new(events::ChannelBus::new())).await
}

async fn start_peer_with_bus(
    store: Arc<RegolithStore>,
    strict: bool,
    event_bus: Arc<dyn events::Bus>,
) -> std::sync::Arc<PincPeer<RegolithStore>> {
    let database = Arc::new(
        db::DB::open_from_arc(Arc::clone(&store))
            .await
            .expect("open database"),
    );
    start_peer_with_database(store, database, strict, event_bus).await
}

async fn start_peer_with_database(
    store: Arc<RegolithStore>,
    database: Arc<db::DB<RegolithStore>>,
    strict: bool,
    event_bus: Arc<dyn events::Bus>,
) -> std::sync::Arc<PincPeer<RegolithStore>> {
    let document_acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(
        Arc::new(acp::MemoryZanzibarStore::new()),
    ));
    let endpoint = PincEndpointConfig::new(
        defra_pinc::generate_seed().expect("peer key"),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    );
    let mut config = PincPeerConfig::new(endpoint, document_acp, edge::testing::edge());
    config.strict_replicated_doc_access = strict;
    Arc::new(
        PincPeer::start(store, database, event_bus, config)
            .await
            .expect("start peer"),
    )
}

#[nuclei::test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.chunk_pairing")]
async fn remove_replicator_pairs_an_old_chunk_record_before_live_apply() {
    const SDL: &str = "type Article { kind: String @immutable body: String @chunk(maxChars: 64) } type Note { text: String }";

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(db::DB::open_from_arc(Arc::clone(&store)).await.unwrap());
    database
        .add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let local =
        start_peer_with_database(store, database, false, Arc::new(events::ChannelBus::new())).await;
    let remote = start_peer(Arc::new(RegolithStore::in_memory().unwrap()), false).await;

    let article = local
        .doc_pusher
        .get_collection_id("Article")
        .expect("article collection");
    let chunks = local
        .doc_pusher
        .get_collection_id("Article__body_chunk")
        .expect("chunk collection");
    let note = local
        .doc_pusher
        .get_collection_id("Note")
        .expect("note collection");
    let info = p2p::ReplicatorInfo::from_raw_with_filters(
        remote.local_peer_id.clone(),
        vec![article.clone(), chunks.clone(), note],
        Vec::new(),
        [(
            article.clone(),
            p2p::ReplicationFilter::eq("kind", json!("public")),
        )]
        .into(),
    );
    assert!(info.chunk_sources.is_empty());
    local
        .doc_pusher
        .persist_replicator_info(&info)
        .await
        .unwrap();

    let remote_addr = remote
        .ops
        .shareable_address()
        .await
        .expect("remote address")
        .expect("remote has a shareable address");
    local
        .ops
        .remove_replicator(vec!["Note".into()], Some(&remote_addr))
        .await
        .expect("remove note");

    let live = local
        .coordinator
        .replicators()
        .get_replicator_info(&remote.local_peer_id)
        .expect("the narrowed replicator is live");
    assert_eq!(live.collections, vec![article.clone(), chunks.clone()]);
    assert_eq!(
        live.chunk_sources,
        [(chunks.clone(), article)].into(),
        "removal must pair a record written before chunk sources existed"
    );
    assert!(live.is_filtered_for_collection(&chunks));

    remote.shutdown.shutdown().await;
    local.shutdown.shutdown().await;
}

/// How a test takes a replicator away.
#[derive(Clone, Copy, Debug)]
enum Removal {
    Deny,
    RemoveAll,
}

/// Takes away a replicator of `users` whose stored row cannot be decoded, and
/// returns whether it is still live and which collections stay durably
/// subscribed, the set a restart joins again.
async fn remove_after_an_unreadable_stored_row(removal: Removal) -> (bool, Vec<String>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(db::DB::open_from_arc(Arc::clone(&store)).await.unwrap());
    let local = start_peer_with_database(
        store,
        database.clone(),
        false,
        Arc::new(events::ChannelBus::new()),
    )
    .await;
    let remote = start_peer(Arc::new(RegolithStore::in_memory().unwrap()), false).await;
    let peer_id = remote.local_peer_id.clone();

    database
        .peerstore()
        .create_replicator(&peer_id, b"not a replicator record")
        .await
        .unwrap();
    local
        .coordinator
        .replicators()
        .set_replicator_info(p2p::ReplicatorInfo::from_raw(
            peer_id.clone(),
            vec!["users".into()],
            Vec::new(),
        ));
    local
        .coordinator
        .subscribe_collection("users")
        .await
        .unwrap();

    match removal {
        Removal::Deny => local
            .ops
            .deny_peer(&TransportPeerId::new(peer_id.clone()).unwrap())
            .await
            .unwrap(),
        Removal::RemoveAll => {
            let remote_addr = remote
                .ops
                .shareable_address()
                .await
                .expect("remote address")
                .expect("remote has a shareable address");
            local
                .ops
                .remove_replicator(Vec::new(), Some(&remote_addr))
                .await
                .unwrap();
        }
    }
    let live = local
        .coordinator
        .replicators()
        .get_replicator_info(&peer_id)
        .is_some();
    let subscribed = local
        .coordinator
        .get_subscribed_collections()
        .await
        .unwrap();

    remote.shutdown.shutdown().await;
    local.shutdown.shutdown().await;
    (live, subscribed)
}

/// A deny removes the live replicator even when the durable row it deletes is
/// unreadable, and unsubscribes the collections that replicator named; the
/// stored row is already gone, so leaving either would restore a replicator,
/// or a subscription, the node no longer has.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.deny")]
async fn deny_removes_a_replicator_after_an_unreadable_stored_row() {
    let (live, subscribed) = remove_after_an_unreadable_stored_row(Removal::Deny).await;
    assert!(
        !live,
        "the live replicator must not survive a completed deny"
    );
    assert!(
        subscribed.is_empty(),
        "a deny left the unreadable replicator's collections subscribed: {subscribed:?}"
    );
}

/// A full removal of a replicator whose stored row is unreadable unsubscribes
/// the collections its live record named, as it does for a readable row.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.deny")]
async fn a_full_removal_unsubscribes_an_unreadable_stored_row() {
    let (live, subscribed) = remove_after_an_unreadable_stored_row(Removal::RemoveAll).await;
    assert!(!live, "the live replicator must not survive a full removal");
    assert!(
        subscribed.is_empty(),
        "a full removal left the unreadable replicator's collections subscribed: {subscribed:?}"
    );
}

/// The endpoint accepts before `start` returns, so a block merged or served
/// before a caller could bind ACP would bypass it.
#[nuclei::test]
async fn document_acp_is_bound_before_start_returns() {
    let peer = start_peer(Arc::new(RegolithStore::in_memory().unwrap()), true).await;

    let merge_handler = &peer.replication.merge_handler;
    let bound = (
        merge_handler.document_acp().is_some(),
        merge_handler.strict_replicated_doc_access(),
        peer.coordinator.document_acp().is_some(),
    );
    peer.shutdown.shutdown().await;

    assert_eq!(
        bound,
        (true, true, true),
        "(merge ACP, strict, coordinator ACP) must be set when start returns"
    );
}

/// A task that outlives shutdown keeps the store open, so the same path
/// cannot be reopened (#1309).
#[nuclei::test]
async fn shutdown_releases_every_store_reference() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let peer = start_peer(Arc::clone(&store), false).await;

    peer.shutdown.shutdown().await;
    drop(peer);

    let released = p2p::rt::time::timeout(Duration::from_secs(5), async {
        while Arc::strong_count(&store) > 1 {
            p2p::rt::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        released.is_ok(),
        "{} store references outlived the peer",
        Arc::strong_count(&store) - 1
    );
}

async fn next_peer_connection(
    subscription: &mut events::Subscription,
) -> events::PeerConnectionData {
    p2p::rt::time::timeout(Duration::from_secs(10), subscription.recv())
        .await
        .expect("peer connection event within timeout")
        .expect("subscription open")
        .as_peer_connection()
        .expect("peer connection data")
        .clone()
}

/// Connecting and disconnecting a peer reach the event bus, so embedders can
/// track presence without polling `connected_peers` (#1989).
#[nuclei::test]
async fn peer_connection_changes_are_published() {
    let bus = Arc::new(events::ChannelBus::new());
    let mut connections =
        events::Bus::subscribe(bus.as_ref(), &[events::EventName::PeerConnection]);
    let local = start_peer_with_bus(
        Arc::new(RegolithStore::in_memory().unwrap()),
        false,
        bus.clone(),
    )
    .await;
    let remote = start_peer(Arc::new(RegolithStore::in_memory().unwrap()), false).await;

    let remote_addr = remote
        .ops
        .shareable_address()
        .await
        .expect("remote address")
        .expect("remote has a shareable address");
    local.ops.connect_peer(&remote_addr).await.expect("connect");

    let opened = next_peer_connection(&mut connections).await;
    assert_eq!(opened.peer_id, remote.local_peer_id);
    assert!(opened.connected);

    remote.shutdown.shutdown().await;
    let closed = next_peer_connection(&mut connections).await;
    assert_eq!(closed.peer_id, remote.local_peer_id);
    assert!(!closed.connected);

    local.shutdown.shutdown().await;
}

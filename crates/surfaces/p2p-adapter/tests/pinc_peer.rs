//! The pinc peer's startup and shutdown contracts.
#![cfg(feature = "pinc")]

use std::sync::Arc;
use std::time::Duration;

use defra_core::{BlobValue, RequestContext};
use defra_p2p_adapter::{
    P2PError, PieceReply, PieceRequest, PincPeer, PincPeerConfig, ReplicatorChange,
    ReplicatorChangeGate, ReplicatorChangeWait, TransportPeerId, Want, PIECES_PROTOCOL,
};
use defra_pinc::{PincEndpointConfig, PincResponseToken, PincTransport};
use document::{Document, NormalValue};
use futures::future::{select, Either};
use p2p::message::{BranchableSyncReply, DocSyncReply};
use p2p::transport::{P2PTransport, TransportEvent};
use query::mutator::DocMutator;
use regolith::sync::Event;
use serde_json::json;
use storage::RegolithStore;

async fn start_peer(store: Arc<RegolithStore>, strict: bool) -> std::sync::Arc<PincPeer> {
    start_peer_with_bus(store, strict, Arc::new(events::ChannelBus::new())).await
}

async fn start_peer_with_bus(
    store: Arc<RegolithStore>,
    strict: bool,
    event_bus: Arc<dyn events::Bus>,
) -> std::sync::Arc<PincPeer> {
    let database = Arc::new(
        db::DB::open_from_arc(Arc::clone(&store))
            .await
            .expect("open database"),
    );
    start_peer_with_database(store, database, strict, event_bus).await
}

async fn start_peer_with_database(
    store: Arc<RegolithStore>,
    database: Arc<db::DB>,
    strict: bool,
    event_bus: Arc<dyn events::Bus>,
) -> std::sync::Arc<PincPeer> {
    start_peer_with_gate(store, database, strict, event_bus, None).await
}

async fn start_peer_with_gate(
    store: Arc<RegolithStore>,
    database: Arc<db::DB>,
    strict: bool,
    event_bus: Arc<dyn events::Bus>,
    gate: Option<Arc<dyn ReplicatorChangeGate>>,
) -> std::sync::Arc<PincPeer> {
    let document_acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(
        Arc::new(acp::MemoryZanzibarStore::new()),
    ));
    let endpoint = PincEndpointConfig::new(
        defra_pinc::PeerSeeds::generate().expect("peer key"),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    );
    let mut config = PincPeerConfig::new(endpoint, document_acp, edge::testing::edge());
    config.strict_replicated_doc_access = strict;
    config.replicator_change_gate = gate;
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

/// Holds the first removal between its durable write and its live apply, and
/// reports when that removal's live apply finished.
#[derive(Default)]
struct HoldFirstRemoval {
    taken: std::sync::atomic::AtomicBool,
    entered: Event,
    released: Event,
    applied: Event,
}

impl ReplicatorChangeGate for HoldFirstRemoval {
    fn between_disk_and_live(&self, change: ReplicatorChange) -> ReplicatorChangeWait<'_> {
        Box::pin(async move {
            if change == ReplicatorChange::Remove
                && !self.taken.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                self.entered.set();
                self.released.wait().await;
            }
        })
    }

    fn after_live(&self, change: ReplicatorChange) {
        if change == ReplicatorChange::Remove {
            self.applied.set();
        }
    }
}

/// A caller that stops waiting once the removal's durable write committed
/// does not stop its live apply: the live replicator ends up matching the
/// stored row.
#[nuclei::test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race.abandoned_caller")]
async fn a_removal_applies_live_after_its_caller_stops_waiting() {
    const SDL: &str = "type Users { name: String } type Notes { text: String }";

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(db::DB::open_from_arc(Arc::clone(&store)).await.unwrap());
    database
        .add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let gate = Arc::new(HoldFirstRemoval::default());
    let bus = Arc::new(events::ChannelBus::new());
    let local = start_peer_with_gate(
        store,
        database,
        false,
        Arc::clone(&bus) as Arc<dyn events::Bus>,
        Some(Arc::clone(&gate) as Arc<dyn ReplicatorChangeGate>),
    )
    .await;
    let remote = start_peer(Arc::new(RegolithStore::in_memory().unwrap()), false).await;
    let notes = local
        .doc_pusher
        .get_collection_id("Notes")
        .expect("notes collection");
    let remote_addr = remote
        .ops
        .shareable_address()
        .await
        .expect("remote address")
        .expect("remote has a shareable address");
    local
        .ops
        .add_replicator(
            vec!["Users".into(), "Notes".into()],
            Some(&remote_addr),
            Default::default(),
            Vec::new(),
            None,
        )
        .await
        .expect("add replicator");

    let mut completed =
        events::Bus::subscribe(bus.as_ref(), &[events::EventName::ReplicatorCompleted]);
    let removal = local
        .ops
        .remove_replicator(vec!["Users".into()], Some(&remote_addr));
    let held = select(removal, Box::pin(gate.entered.wait()));
    match p2p::rt::time::timeout(Duration::from_secs(10), held)
        .await
        .expect("the removal reaches the gate")
    {
        Either::Right((_, removal)) => drop(removal),
        Either::Left(_) => panic!("the removal finished without reaching the gate"),
    }
    gate.released.set();
    p2p::rt::time::timeout(Duration::from_secs(10), gate.applied.wait())
        .await
        .expect("the abandoned removal applies live");
    p2p::rt::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = completed.recv().await {
            if matches!(event.data, events::MessageData::ReplicatorCompleted) {
                return;
            }
        }
        panic!("completion subscription closed");
    })
    .await
    .expect("the abandoned removal publishes completion");
    while let Ok(event) = completed.try_recv() {
        assert!(
            !matches!(event.data, events::MessageData::ReplicatorCompleted),
            "exactly one removal completion"
        );
    }

    let live = local
        .coordinator
        .replicators()
        .get_replicator_info(&remote.local_peer_id)
        .expect("the narrowed replicator is live");
    assert_eq!(live.collections, vec![notes.clone()]);
    let stored = local
        .doc_pusher
        .load_persisted_replicators()
        .await
        .expect("load stored replicators")
        .expect("a pusher with storage");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].collections, vec![notes]);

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

/// A zero governance sweep interval is refused before the peer binds, so a
/// node can neither be started with a sweep that never pauses nor be left
/// with a half-started peer.
#[nuclei::test]
async fn a_zero_governance_sweep_interval_is_refused_before_the_peer_starts() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(
        db::DB::open_from_arc(Arc::clone(&store))
            .await
            .expect("open database"),
    );
    let document_acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(
        Arc::new(acp::MemoryZanzibarStore::new()),
    ));
    let endpoint = PincEndpointConfig::new(
        defra_pinc::PeerSeeds::generate().expect("peer key"),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    );
    let mut config = PincPeerConfig::new(endpoint, document_acp, edge::testing::edge());
    config.governance_sweep_interval = Duration::ZERO;

    let refused = PincPeer::start(
        store,
        Arc::clone(&database),
        Arc::new(events::ChannelBus::new()),
        config,
    )
    .await;
    let Err(error) = refused else {
        panic!("a zero sweep interval must be refused");
    };
    assert!(
        matches!(error, P2PError::ZeroGovernanceSweepInterval),
        "{error:?}"
    );
    assert!(!error.to_string().is_empty());
    assert!(
        database
            .set_peer_read_validator(Arc::new(AllowsDocs(Vec::new())))
            .is_ok(),
        "a refused start leaves the validator installable"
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

/// The pull loop of a view's switch, which waits minutes between attempts,
/// ends with the peer rather than with the edge the peer runs on.
#[nuclei::test]
async fn shutdown_ends_a_running_switchs_pull() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let context = defra_core::RequestContext::ambient();
    let database = Arc::new(db::DB::open_from_arc(Arc::clone(&store)).await.unwrap());
    database
        .add_collection(&context, "type Users { name: String }")
        .await
        .unwrap();
    let view = db::DbTransactionRegistry::new(Arc::clone(&database))
        .add_view(
            &context,
            "Users { name }",
            "type UserView @storage(mode: Materialized) { name: String }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap()
        .remove(0);
    database.delete_collection("Users").await.unwrap();
    let refresh = p2p::rt::time::timeout(
        Duration::from_secs(2),
        database.refresh_views(db::CollectionSelector::default()),
    )
    .await;
    assert!(refresh.is_err(), "no peer serves the view");
    let running = database.running_view_switch(view.root_id).await.unwrap();
    assert!(running.is_some(), "the switch still runs");
    drop(database);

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

#[nuclei::test]
#[mantra_macros::req_test("defra.p2p.completion_lane")]
async fn max_active_completions_reaches_the_started_peer() {
    for (configured, expected) in [
        (p2p::sync::DEFAULT_MAX_ACTIVE_COMPLETIONS, 16),
        (4, 4),
        (32, 32),
        (0, 1),
    ] {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let database = Arc::new(
            db::DB::open_from_arc(Arc::clone(&store))
                .await
                .expect("open database"),
        );
        let document_acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(
            Arc::new(acp::MemoryZanzibarStore::new()),
        ));
        let endpoint = PincEndpointConfig::new(
            defra_pinc::PeerSeeds::generate().expect("peer key"),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        );
        let mut config = PincPeerConfig::new(endpoint, document_acp, edge::testing::edge());
        config.sync.max_active_completions = configured;
        let peer = PincPeer::start(store, database, Arc::new(events::ChannelBus::new()), config)
            .await
            .expect("start peer");

        assert_eq!(peer.coordinator.completion_capacity(), expected);
        let status = peer.ops.sync_status().await.expect("sync status");
        assert_eq!(
            status["request_dispatch"]["completion_capacity"],
            serde_json::json!(expected)
        );
        peer.shutdown.shutdown().await;
    }
}

/// A bare pinc endpoint in place of a peer: it answers a request only when
/// the test does.
struct SilentPeer {
    transport: PincTransport,
    events: p2p::sync::DispatchReceiver<TransportEvent<PincResponseToken>>,
    task: edge::Task<()>,
}

impl SilentPeer {
    async fn connected_to(peer: &PincPeer) -> Self {
        let config = PincEndpointConfig::new(
            defra_pinc::PeerSeeds::generate().expect("peer key"),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        );
        let (transport, events, _replicators, task) =
            defra_pinc::spawn_endpoint(config, edge::testing::edge())
                .await
                .expect("spawn endpoint");
        peer.transport
            .dial(
                transport.local_peer_id(),
                transport.listen_addresses().await.expect("addresses"),
            )
            .await
            .expect("dial");
        peer.transport
            .poll_until_connected(transport.local_peer_id(), Duration::from_secs(5))
            .await
            .expect("connect");
        Self {
            transport,
            events,
            task,
        }
    }

    /// The next document or branchable sync request, which stays unanswered.
    async fn asked(&mut self) -> TransportEvent<PincResponseToken> {
        loop {
            let event = self.events.recv().await.expect("endpoint running");
            if matches!(
                event,
                TransportEvent::DocSyncRequest { .. }
                    | TransportEvent::BranchableSyncRequest { .. }
            ) {
                return event;
            }
        }
    }

    /// Answer `request` with nothing to send.
    async fn answer(&self, request: TransportEvent<PincResponseToken>) {
        match request {
            TransportEvent::DocSyncRequest { request, token, .. } => {
                let reply = DocSyncReply::success(&request.message_id, Vec::new());
                self.transport
                    .send_doc_sync_response_token(token.expect("token"), reply)
                    .await
            }
            TransportEvent::BranchableSyncRequest { request, token, .. } => {
                let reply = BranchableSyncReply::success(
                    &request.message_id,
                    &request.collection_id,
                    Vec::new(),
                );
                self.transport
                    .send_branchable_sync_response_token(token.expect("token"), reply)
                    .await
            }
            other => panic!("not a sync request: {other:?}"),
        }
        .expect("send the reply");
    }

    async fn shutdown(self) {
        self.transport.shutdown().await.expect("shut down");
        self.task.await.expect("endpoint task");
    }
}

#[derive(Clone, Copy)]
enum SyncKind {
    Documents,
    Branchable,
}

/// Sync `kind` from two peers that hold their replies. With a limit of one,
/// the second is asked only once the first has replied; with two, both are
/// asked while neither has.
async fn assert_sync_asks_within_the_limit(kind: SyncKind) {
    for limit in [1, 2] {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let database = Arc::new(
            db::DB::open_from_arc(Arc::clone(&store))
                .await
                .expect("open database"),
        );
        let collection_id = database
            .add_collection(
                &defra_core::RequestContext::ambient(),
                "type Users @branchable { name: String }",
            )
            .await
            .expect("add collection")[0]
            .collection_id
            .clone();
        let document_acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(
            Arc::new(acp::MemoryZanzibarStore::new()),
        ));
        let endpoint = PincEndpointConfig::new(
            defra_pinc::PeerSeeds::generate().expect("peer key"),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        );
        let mut config = PincPeerConfig::new(endpoint, document_acp, edge::testing::edge());
        config.sync.max_active_completions = limit;
        let peer = PincPeer::start(store, database, Arc::new(events::ChannelBus::new()), config)
            .await
            .expect("start peer");
        let mut left = SilentPeer::connected_to(&peer).await;
        let mut right = SilentPeer::connected_to(&peer).await;

        let ops = Arc::clone(&peer.ops);
        let sync = p2p::rt::spawn(async move {
            match kind {
                SyncKind::Documents => {
                    ops.sync_documents(
                        "Users",
                        vec!["bae-nobody-has-it".to_owned()],
                        Some(Duration::from_secs(20)),
                    )
                    .await
                }
                SyncKind::Branchable => ops.sync_branchable_collection(&collection_id).await,
            }
        });

        let (request, left_first) = match p2p::rt::time::timeout(
            Duration::from_secs(10),
            select(Box::pin(left.asked()), Box::pin(right.asked())),
        )
        .await
        .expect("no peer was asked")
        {
            Either::Left((request, _)) => (request, true),
            Either::Right((request, _)) => (request, false),
        };
        let (asked, waiting) = match left_first {
            true => (&left, &mut right),
            false => (&right, &mut left),
        };
        let early = p2p::rt::time::timeout(Duration::from_millis(500), waiting.asked()).await;
        assert_eq!(
            early.is_ok(),
            limit == 2,
            "with a limit of {limit}, was the second peer asked before the first replied?"
        );
        asked.answer(request).await;
        let second = match early {
            Ok(second) => second,
            Err(_) => p2p::rt::time::timeout(Duration::from_secs(10), waiting.asked())
                .await
                .expect("the second peer was not asked once the first had replied"),
        };
        waiting.answer(second).await;

        match kind {
            // Nobody has the document, so the sync would ask again until it
            // gives up: end it here.
            SyncKind::Documents => drop(sync),
            SyncKind::Branchable => {
                p2p::rt::time::timeout(Duration::from_secs(10), sync.join())
                    .await
                    .expect("the sync did not end once both peers had replied")
                    .expect("sync task")
                    .expect("both peers answered, so the sync succeeds");
            }
        }
        peer.shutdown.shutdown().await;
        left.shutdown().await;
        right.shutdown().await;
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.p2p.completion_lane")]
async fn a_document_sync_asks_as_many_peers_at_once_as_configured() {
    assert_sync_asks_within_the_limit(SyncKind::Documents).await;
}

#[nuclei::test]
#[mantra_macros::req_test("defra.p2p.completion_lane")]
async fn a_branchable_sync_asks_as_many_peers_at_once_as_configured() {
    assert_sync_asks_within_the_limit(SyncKind::Branchable).await;
}

async fn pieces_reply(recv: &mut defra_pinc::ProtocolRecvStream) -> PieceReply {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await.expect("reply length");
    let len = u32::from_be_bytes(len) as usize;
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body).await.expect("reply body");
    PieceReply::decode(&body).expect("decode the pieces reply")
}

#[nuclei::test]
async fn a_connected_reader_is_served_a_values_pieces_over_its_own_stream() {
    const SDL: &str = "type Recording { title: String audio: Blob }";
    const LARGE: usize = 200 * 1024;
    const RANGE: u64 = 64 * 1024;

    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(
        db::DB::open_from_arc(Arc::clone(&store))
            .await
            .expect("open database"),
    );
    let versions = database
        .add_collection(&RequestContext::ambient(), SDL)
        .await
        .expect("add collection");
    let data: Vec<u8> = (0..LARGE).map(|i| (i * 31 + 7) as u8).collect();
    let mut doc = Document::new(versions[0].clone());
    doc.set("title", NormalValue::String("talk".into()))
        .unwrap();
    doc.set("audio", NormalValue::Blob(BlobValue::inline(data.clone())))
        .unwrap();
    let created = db::AutoCommitMutator::new(Arc::clone(&database))
        .create("Recording", doc)
        .await
        .expect("create recording");
    let commit =
        defra_core::Block::from_dag_cbor(created.commit_block.as_deref().unwrap()).unwrap();
    let audio_block = commit
        .links
        .unwrap()
        .into_iter()
        .find(|link| link.name == "audio")
        .expect("the composite links its audio block")
        .link;
    let doc_id = created.doc_id.to_string();
    let stored = db::AutoCommitMutator::new(Arc::clone(&database))
        .get_for_update("Recording", &created.doc_id)
        .await
        .expect("read recording")
        .expect("the recording is stored");
    let Some(NormalValue::Blob(audio)) = stored.get("audio") else {
        panic!("audio is not a blob");
    };
    let root = audio.pieces_root().expect("the audio is cut").to_cid();

    let server =
        start_peer_with_database(store, database, false, Arc::new(events::ChannelBus::new())).await;
    let reader = start_peer(Arc::new(RegolithStore::in_memory().unwrap()), false).await;
    let addrs = server
        .transport
        .listen_addresses()
        .await
        .expect("server addresses");
    let server_id = server.transport.local_peer_id().clone();

    let list_request = PieceRequest::new(doc_id.clone(), audio_block, root, Want::List);
    let (_send, mut recv) = reader
        .transport
        .open_stream(
            &server_id,
            addrs.clone(),
            &PIECES_PROTOCOL,
            list_request.encode().expect("encode the list request"),
        )
        .await
        .expect("open the list stream");
    let list = p2p::rt::time::timeout(Duration::from_secs(20), pieces_reply(&mut recv))
        .await
        .expect("the list reply in time");
    let PieceReply::Bytes(list_bytes) = list else {
        panic!("the reader is served the list, got {list:?}");
    };
    assert!(!list_bytes.is_empty());

    let range_request = PieceRequest::new(
        doc_id,
        audio_block,
        root,
        Want::Stored {
            start: 0,
            end: RANGE,
        },
    );
    let (_send, mut recv) = reader
        .transport
        .open_stream(
            &server_id,
            addrs,
            &PIECES_PROTOCOL,
            range_request.encode().expect("encode the range request"),
        )
        .await
        .expect("open the range stream");
    let range = p2p::rt::time::timeout(Duration::from_secs(20), pieces_reply(&mut recv))
        .await
        .expect("the range reply in time");
    let PieceReply::Bytes(chunk) = range else {
        panic!("the reader is served the range, got {range:?}");
    };
    assert_eq!(chunk, data[..RANGE as usize]);

    reader.shutdown.shutdown().await;
    server.shutdown.shutdown().await;
}

/// Allows the documents it names and refuses every other one.
struct AllowsDocs(Vec<String>);

#[async_trait::async_trait]
impl db::peer_read::PeerReadValidator for AllowsDocs {
    fn governs(&self, _collection: &schema::CollectionVersion) -> bool {
        true
    }

    async fn may_receive(&self, request: &db::peer_read::PeerReadRequest<'_>) -> db::Result<bool> {
        Ok(request
            .doc_id
            .is_some_and(|doc_id| self.0.iter().any(|allowed| allowed == doc_id)))
    }
}

/// The blocks in the CAR reply to a peer asking `provider` for `head` by its id.
async fn head_blocks_in_reply(
    requester: &PincTransport,
    replies: &mut p2p::sync::DispatchReceiver<TransportEvent<PincResponseToken>>,
    provider: &p2p::transport::PeerId,
    head: cid::Cid,
) -> Vec<cid::Cid> {
    let query = requester
        .sync_blocks(head, vec![provider.clone()], vec![head])
        .await
        .expect("ask for the head block");
    loop {
        let event = p2p::rt::time::timeout(Duration::from_secs(10), replies.recv())
            .await
            .expect("a reply within the timeout")
            .expect("endpoint running");
        match event {
            TransportEvent::CarFetchResponse {
                query_id: Some(query_id),
                car_data,
                ..
            } if query_id == query => {
                let (_roots, blocks) =
                    p2p::sync::car::decode_car(&car_data).expect("decode the CAR reply");
                return blocks.into_iter().map(|(cid, _)| cid).collect();
            }
            TransportEvent::BlockSyncComplete {
                query_id, error, ..
            } if query_id == query => panic!("the request ended without a reply: {error:?}"),
            _ => {}
        }
    }
}

/// A peer asking a node with an installed validator for the head block of each
/// document by its id receives the allowed document's block and not the
/// refused document's.
#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.car")]
async fn a_refused_documents_head_block_is_missing_from_a_car_reply() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(
        db::DB::open_from_arc(Arc::clone(&store))
            .await
            .expect("open database"),
    );
    database
        .add_collection(
            &defra_core::RequestContext::ambient(),
            "type Users { name: String }",
        )
        .await
        .expect("add collection");
    let collection = database
        .get_collection("Users")
        .expect("users collection")
        .expect("created collection");

    let mut allowed_doc = document::Document::new(collection.schema_arc());
    allowed_doc.set("name", "allowed").unwrap();
    let allowed = db::AutoCommitMutator::new(Arc::clone(&database))
        .create("Users", allowed_doc)
        .await
        .expect("create the allowed document");
    let mut refused_doc = document::Document::new(collection.schema_arc());
    refused_doc.set("name", "refused").unwrap();
    let refused = db::AutoCommitMutator::new(Arc::clone(&database))
        .create("Users", refused_doc)
        .await
        .expect("create the refused document");
    let allowed_head = allowed.commit_cid.expect("allowed head cid");
    let refused_head = refused.commit_cid.expect("refused head cid");

    database
        .set_peer_read_validator(Arc::new(AllowsDocs(vec![allowed.doc_id.to_string()])))
        .unwrap();
    let provider = start_peer_with_database(
        store,
        Arc::clone(&database),
        false,
        Arc::new(events::ChannelBus::new()),
    )
    .await;

    let config = PincEndpointConfig::new(
        defra_pinc::PeerSeeds::generate().expect("peer key"),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    );
    let (requester, mut replies, _replicators, task) =
        defra_pinc::spawn_endpoint(config, edge::testing::edge())
            .await
            .expect("spawn endpoint");
    requester
        .dial(
            provider.transport.local_peer_id(),
            provider
                .transport
                .listen_addresses()
                .await
                .expect("provider addresses"),
        )
        .await
        .expect("dial the provider");
    requester
        .poll_until_connected(provider.transport.local_peer_id(), Duration::from_secs(5))
        .await
        .expect("connect to the provider");
    provider
        .transport
        .poll_until_connected(requester.local_peer_id(), Duration::from_secs(5))
        .await
        .expect("the provider sees the requester");
    let provider_id = provider.transport.local_peer_id().clone();

    let arrived = head_blocks_in_reply(&requester, &mut replies, &provider_id, allowed_head).await;
    assert!(
        arrived.contains(&allowed_head),
        "the allowed document's head block arrives: {arrived:?}"
    );
    let missing = head_blocks_in_reply(&requester, &mut replies, &provider_id, refused_head).await;
    assert!(
        !missing.contains(&refused_head),
        "the refused document's head block is missing from the reply: {missing:?}"
    );

    provider.shutdown.shutdown().await;
    requester.shutdown().await.expect("shut down the requester");
    task.await.expect("endpoint task");
}

/// A validator installed after the peer started is refused and nothing is
/// installed.
#[nuclei::test]
#[mantra_macros::req_test("defra.peer_read_validator.install")]
async fn installing_a_validator_after_the_peer_started_fails() {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(
        db::DB::open_from_arc(Arc::clone(&store))
            .await
            .expect("open database"),
    );
    let peer = start_peer_with_database(
        store,
        Arc::clone(&database),
        false,
        Arc::new(events::ChannelBus::new()),
    )
    .await;

    let error = database
        .set_peer_read_validator(Arc::new(AllowsDocs(Vec::new())))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("install the peer-read validator before the peer starts"),
        "{error}"
    );
    assert!(
        database.peer_read_validator().is_none(),
        "a refused late install leaves nothing installed"
    );

    peer.shutdown.shutdown().await;
}

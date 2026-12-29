//! The pinc peer's startup and shutdown contracts.
#![cfg(feature = "pinc")]

use std::sync::Arc;
use std::time::Duration;

use defra_p2p_adapter::{P2PError, PincPeer, PincPeerConfig};
use defra_pinc::{PincEndpointConfig, PincResponseToken, PincTransport};
use futures::future::{select, Either};
use p2p::message::{BranchableSyncReply, DocSyncReply};
use p2p::transport::{P2PTransport, TransportEvent};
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
        defra_pinc::generate_seed().expect("peer key"),
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
    );
    let mut config = PincPeerConfig::new(endpoint, document_acp, edge::testing::edge());
    config.governance_sweep_interval = Duration::ZERO;

    let refused =
        PincPeer::start(store, database, Arc::new(events::ChannelBus::new()), config).await;
    let Err(error) = refused else {
        panic!("a zero sweep interval must be refused");
    };
    assert!(
        matches!(error, P2PError::ZeroGovernanceSweepInterval),
        "{error:?}"
    );
    assert!(!error.to_string().is_empty());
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
            defra_pinc::generate_seed().expect("peer key"),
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
            defra_pinc::generate_seed().expect("peer key"),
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
            defra_pinc::generate_seed().expect("peer key"),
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

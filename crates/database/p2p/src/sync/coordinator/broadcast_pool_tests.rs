use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use blockstore::DefraBlockstore;
use storage::RegolithStore;

use super::access_tests::NoopTransport;
use super::broadcast_room::BroadcastRoom;
use super::{SyncCoordinator, NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT};
use crate::network::Network;
use crate::sync::{BroadcastResult, SyncConfig};

type Coordinator = Arc<SyncCoordinator>;

/// The bytes of pending gossip the room-bounded tests allow.
const ROOM: usize = 1_000;

async fn coordinator_on(edge: &edge::Edge) -> Coordinator {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let (coordinator, _events) = SyncCoordinator::new(
        NoopTransport::new(),
        blockstore,
        crate::network::Network::on(edge.clone()),
        SyncConfig::default(),
    )
    .await
    .unwrap();
    Arc::new(coordinator)
}

async fn coordinator() -> Coordinator {
    coordinator_on(&edge::testing::edge()).await
}

/// Every publish slot, held until the returned permits are dropped.
fn take_every_slot(coordinator: &SyncCoordinator) -> Vec<regolith::sync::OwnedSemaphorePermit> {
    (0..NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT)
        .map(|_| {
            coordinator
                .runtime
                .shutdown
                .try_acquire_non_authoritative_broadcast_slot()
                .expect("a free slot")
        })
        .collect()
}

#[nuclei::test]
async fn spawn_or_run_detaches_while_a_slot_is_free() {
    let coordinator = coordinator().await;
    let (release_tx, release_rx) = crate::rt::oneshot::channel::<()>();
    let finished = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&finished);

    coordinator
        .spawn_or_run_non_authoritative_broadcast("test", async move {
            let _ = release_rx.await;
            observed.store(true, Ordering::SeqCst);
        })
        .await;

    assert!(
        !finished.load(Ordering::SeqCst),
        "a free slot means the future was detached"
    );
    let _ = release_tx.send(());
}

#[nuclei::test]
async fn spawn_or_run_runs_inline_when_the_pool_is_full() {
    let coordinator = coordinator().await;
    let _slots = take_every_slot(&coordinator);
    let hold = Arc::new(crate::rt::Notify::new());
    for _ in 0..NON_AUTHORITATIVE_BROADCAST_TASK_LIMIT {
        let hold = Arc::clone(&hold);
        coordinator
            .spawn_non_authoritative_broadcast_task("filler", 0, async move {
                hold.notified().await;
            })
            .unwrap();
    }
    let ran = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&ran);

    coordinator
        .spawn_or_run_non_authoritative_broadcast("test", async move {
            observed.store(true, Ordering::SeqCst);
        })
        .await;

    assert!(
        ran.load(Ordering::SeqCst),
        "a full pool must run the future inline, not drop it"
    );
}

/// A coordinator on an edge whose waits for room or a slot last `deadline`,
/// with all [`ROOM`] bytes of pending gossip held by one task that runs until
/// the returned sender is dropped.
async fn full_room(
    edge: &edge::Edge,
    deadline: Duration,
) -> (Coordinator, regolith::sync::UnboundedSender<()>) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let blockstore = Arc::new(DefraBlockstore::new(store, true));
    let config = SyncConfig {
        broadcast_wait_deadline: deadline,
        broadcast_pending_bytes: ROOM,
        ..SyncConfig::default()
    };
    let (coordinator, _events) = SyncCoordinator::new(
        NoopTransport::new(),
        blockstore,
        crate::network::Network::on(edge.clone()),
        config,
    )
    .await
    .unwrap();
    let coordinator = Arc::new(coordinator);
    coordinator.use_network(Network::on(edge.clone()));
    let (hold, held) = regolith::sync::unbounded::<()>();
    coordinator
        .spawn_non_authoritative_broadcast_task("filler", ROOM, async move {
            let _ = held.recv_async().await;
        })
        .unwrap();
    (coordinator, hold)
}

#[test]
fn a_write_waits_for_room_until_gossip_frees_some() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, hold) = full_room(&edge, Duration::from_secs(30)).await;
        let mut waiting = Box::pin(coordinator.room_to_announce());
        assert!(
            futures::poll!(waiting.as_mut()).is_pending(),
            "a full budget holds the write back"
        );
        drop(hold);
        waiting.await;
        assert_eq!(coordinator.runtime.broadcast_room.in_use(), 0);
    })
    .unwrap();
}

/// #4804: the wait came after the save, so a client gave up on a write that
/// was on disk.
#[test]
fn a_saved_writes_gossip_runs_at_once_even_over_a_full_budget() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, _hold) = full_room(&edge, Duration::from_secs(30)).await;
        let (ran, done) = regolith::sync::unbounded::<()>();
        coordinator
            .spawn_non_authoritative_broadcast_task("saved", 10, async move {
                let _ = ran.try_send(());
            })
            .expect("a saved write's gossip is kept while publishing works");
        done.recv_async().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_full_budget_drops_and_counts_gossip_only_while_publishing_is_stuck() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, _hold) = full_room(&edge, Duration::from_millis(20)).await;
        // Nothing is published, so the wait ends and the write is saved.
        coordinator.room_to_announce().await;
        let dropped = coordinator.spawn_non_authoritative_broadcast_task("late", 10, async {
            panic!("a dropped broadcast must not run");
        });
        assert!(matches!(
            dropped,
            Err(crate::Error::Elapsed(crate::network::Elapsed))
        ));
        assert_eq!(
            coordinator
                .runtime
                .shutdown
                .non_authoritative_broadcast_stats()
                .2,
            1
        );

        coordinator.runtime.broadcast_room.progressed();
        coordinator
            .spawn_non_authoritative_broadcast_task("after", 10, async {})
            .expect("a finished publish ends the stuck state");
    })
    .unwrap();
}

/// #4804: an announcement was dropped for its place in a long queue although
/// publishes kept finishing ahead of it.
#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_publish_slot_wait_outlasts_its_deadline_while_publishes_finish() {
    const DEADLINE: Duration = Duration::from_millis(200);
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, _hold) = full_room(&edge, DEADLINE).await;
        let slots = take_every_slot(&coordinator);
        let network = coordinator.network();
        let (slot, ()) = futures::join!(coordinator.publish_slot(), async {
            let started = std::time::Instant::now();
            while started.elapsed() < DEADLINE * 4 {
                coordinator.runtime.broadcast_room.progressed();
                network.sleep(Duration::from_millis(5)).await;
            }
            drop(slots);
        });
        assert!(slot.is_some(), "the wait keeps its place in the queue");
    })
    .unwrap();
}

/// #4804: signing before the slot let one lane sign a whole backlog while it
/// published almost none of it.
#[test]
fn an_announcement_is_signed_only_once_it_holds_a_publish_slot() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let transport = super::broadcast::tests::TestTransport::new(Vec::new());
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let (coordinator, _events) = SyncCoordinator::new(
            transport.clone(),
            Arc::new(DefraBlockstore::new(store, true)),
            Network::on(edge.clone()),
            SyncConfig::default(),
        )
        .await
        .unwrap();
        let coordinator = Arc::new(coordinator);
        coordinator.access.peer_state.peer_connected("peer");
        let slots = take_every_slot(&coordinator);
        let (cid, block) = head_block();
        let mut announced =
            Box::pin(coordinator.broadcast_local_update(&cid, &block, "doc", "collection"));
        assert!(futures::poll!(announced.as_mut()).is_pending());
        assert_eq!(transport.sign_count(), 0, "it holds no slot yet");
        drop(slots);
        let _ = announced.await;
        assert_eq!(transport.sign_count(), 1);
    })
    .unwrap();
}

#[test]
fn spawned_gossip_holds_room_but_no_publish_slot() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, _hold) = full_room(&edge, Duration::from_secs(30)).await;
        assert_eq!(coordinator.runtime.broadcast_room.in_use(), ROOM);
        assert_eq!(
            coordinator
                .runtime
                .shutdown
                .non_authoritative_broadcast_stats()
                .0,
            0,
            "a slot is taken only around a publish, never across a coalescing window"
        );
    })
    .unwrap();
}

#[test]
fn a_publish_slot_wait_past_its_deadline_is_counted() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, _hold) = full_room(&edge, Duration::from_millis(20)).await;
        let _slots = take_every_slot(&coordinator);
        assert!(coordinator.publish_slot().await.is_none());
        assert_eq!(
            coordinator
                .runtime
                .shutdown
                .non_authoritative_broadcast_stats()
                .2,
            1
        );
    })
    .unwrap();
}

#[test]
fn waiting_gossip_retains_one_task_handle_however_many_writes_wait() {
    // #1099: each write's gossip waits out its coalescing window; as one
    // spawned task each, the retained handles grew with the writes in flight.
    const WRITES: usize = 200;
    let edge = edge::testing::edge();
    edge.block_on(async {
        let coordinator = coordinator_on(&edge).await;
        coordinator.use_network(Network::on(edge.clone()));
        let baseline = coordinator.runtime.shutdown.retained_task_count();
        let (hold, held) = regolith::sync::unbounded::<()>();
        let (finished, done) = regolith::sync::unbounded::<()>();
        for _ in 0..WRITES {
            let (held, finished) = (held.clone(), finished.clone());
            coordinator
                .spawn_non_authoritative_broadcast_task("write", 10, async move {
                    let _ = held.recv_async().await;
                    let _ = finished.try_send(());
                })
                .unwrap();
        }
        coordinator.network().sleep(Duration::from_millis(20)).await;
        assert!(
            coordinator.runtime.shutdown.retained_task_count() <= baseline,
            "{WRITES} waiting writes retained {} task handles over a baseline of {baseline}",
            coordinator.runtime.shutdown.retained_task_count()
        );
        assert_eq!(coordinator.runtime.broadcast_room.in_use(), WRITES * 10);
        drop((hold, held));
        for _ in 0..WRITES {
            done.recv_async().await.unwrap();
        }
    })
    .unwrap();
}

/// A head block with a priority, so the coalescer can order it.
fn head_block() -> (cid::Cid, Vec<u8>) {
    use defra_core::{Block, CompositeDeltaPayload, CrdtDelta};

    let block = Block::new_with_options(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "schema".to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![],
        None,
        None,
    );
    let bytes = block.to_dag_cbor().unwrap();
    let cid = defra_core::block::generate_cid_from_bytes(&bytes).unwrap();
    (cid, bytes)
}

/// A coordinator whose coalescing window far outlasts the test, on a network
/// with no subscriber.
async fn slow_window(edge: &edge::Edge) -> (SyncCoordinator, NoopTransport) {
    let transport = NoopTransport::new();
    transport.set_publish_open(false);
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let (mut coordinator, _events) = SyncCoordinator::new(
        transport.clone(),
        Arc::new(DefraBlockstore::new(store, true)),
        Network::on(edge.clone()),
        SyncConfig::default(),
    )
    .await
    .unwrap();
    coordinator.runtime.broadcast_coalescer = Arc::new(
        crate::sync::broadcast_coalescer::BroadcastCoalescer::with_window(Duration::from_secs(600)),
    );
    (coordinator, transport)
}

async fn assert_announced_at_once(coordinator: &SyncCoordinator) {
    let (cid, block) = head_block();
    let announced = coordinator
        .network()
        .timeout(
            Duration::from_secs(30),
            coordinator.broadcast_local_update(&cid, &block, "doc", "collection"),
        )
        .await;
    assert!(
        matches!(announced, Ok(Ok(BroadcastResult::NoSubscribers))),
        "the write was held for a peer that may subscribe: {announced:?}"
    );
}

/// A write committed while no peer is connected is announced at once, to no
/// one, as Go's `SendUpdate` does. It is not held in the coalescing window for
/// a peer that connects and subscribes during it (#2841).
#[test]
fn a_write_with_no_peer_connected_is_not_held_for_a_peer_that_joins() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, transport) = slow_window(&edge).await;
        assert_announced_at_once(&coordinator).await;
        assert!(transport.published().is_empty());
    })
    .unwrap();
}

/// A write committed while a peer is connected but not yet subscribed is
/// announced at once, to no one, as Go's `SendUpdate`: a connected peer
/// subscribes 90 to 130 ms later, inside the coalescing window, and holding
/// the write for the window would hand it to that peer (#2841).
#[test]
fn a_write_with_no_peer_subscribed_is_not_held_for_a_peer_that_subscribes() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, transport) = slow_window(&edge).await;
        coordinator.access.peer_state.peer_connected("joiner");
        assert_announced_at_once(&coordinator).await;
        assert!(transport.published().is_empty());
    })
    .unwrap();
}

/// A node that only publishes to a topic learns of its subscribers from its
/// first publish there. The rest of that burst, announced before it knew,
/// still goes out.
#[test]
fn a_burst_is_published_to_a_subscriber_seen_after_it_was_announced() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, transport) = slow_window(&edge).await;
        let peers = &coordinator.access.peer_state;
        peers.peer_connected("joiner");
        let slots = take_every_slot(&coordinator);
        let (cid, block) = head_block();
        let mut announced =
            Box::pin(coordinator.broadcast_local_update(&cid, &block, "doc", "collection"));
        assert!(futures::poll!(announced.as_mut()).is_pending());
        peers.peer_subscribed("joiner", "collection".to_string());
        transport.set_publish_open(true);
        drop(slots);
        let announced = announced.await;
        assert!(
            matches!(announced, Ok(BroadcastResult::Success)),
            "{announced:?}"
        );
        assert!(!transport.published().is_empty());
    })
    .unwrap();
}

/// A collection block has an empty `doc_id`: `broadcast_update_with_policy`
/// must never publish on `DefraTopic::document("")`, even with
/// `publish_document_topic = true`.
#[nuclei::test(threads = 0)]
async fn empty_doc_id_skips_document_topic_even_when_document_topics_enabled() {
    let transport = NoopTransport::new();
    let broadcaster = crate::sync::Broadcaster::new(transport.clone());
    let collection_block = crate::message::PushLogBroadcast::new(
        String::new(),
        bytes::Bytes::from_static(&[0x01]),
        "collection-1".to_string(),
        "did:key:creator".to_string(),
        bytes::Bytes::from_static(b"block"),
    );

    let result = broadcaster
        .broadcast_update_with_policy(&collection_block, true)
        .await
        .unwrap();

    assert_eq!(result, BroadcastResult::Success);
    let published = transport.published();
    assert_eq!(published.len(), 1);
    assert_eq!(
        published[0],
        crate::topics::DefraTopic::collection("collection-1")
    );
}

#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn a_waiting_write_goes_on_when_the_coordinator_shuts_down() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, _hold) = full_room(&edge, Duration::from_secs(30)).await;
        let mut waiting = Box::pin(coordinator.room_to_announce());
        assert!(
            futures::poll!(waiting.as_mut()).is_pending(),
            "a full budget holds the write back"
        );
        // The signal alone: the drain would end the filler and free its room.
        coordinator.runtime.shutdown.begin_shutdown();
        let deadline = std::pin::pin!(workers::delay(Duration::from_secs(5)).unwrap());
        assert!(
            matches!(
                futures::future::select(waiting, deadline).await,
                futures::future::Either::Left(_)
            ),
            "shutdown ends the wait"
        );
        assert_eq!(coordinator.runtime.broadcast_room.in_use(), ROOM);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn the_status_counts_the_writes_that_wait_for_room() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let (coordinator, hold) = full_room(&edge, Duration::from_secs(30)).await;
        let counts = || async {
            let status = coordinator.sync_status().await;
            (
                status.non_authoritative_broadcast_waiting,
                status.non_authoritative_broadcast_waits_total,
            )
        };
        assert_eq!(counts().await, (0, 0));

        let mut first = Box::pin(coordinator.room_to_announce());
        let mut second = Box::pin(coordinator.room_to_announce());
        assert!(futures::poll!(first.as_mut()).is_pending());
        assert!(futures::poll!(second.as_mut()).is_pending());
        assert!(futures::poll!(first.as_mut()).is_pending());
        assert_eq!(counts().await, (2, 2), "a write is counted once");

        drop(second);
        assert_eq!(counts().await, (1, 2), "its caller stopped waiting");
        drop(hold);
        first.await;
        coordinator.room_to_announce().await;
        assert_eq!(
            counts().await,
            (0, 2),
            "a write that found room never waited"
        );
    })
    .unwrap();
}

/// Counts the warnings the pending-gossip budget emits on this thread.
struct Warnings(Arc<AtomicUsize>);

impl tracing::Subscriber for Warnings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::WARN && metadata.target().ends_with("broadcast_room")
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
#[mantra_macros::req_test("defra.p2p.announce_backlog")]
fn publishing_found_stuck_warns_once_until_a_publish_finishes() {
    let warnings = Arc::new(AtomicUsize::new(0));
    let _recording = tracing::subscriber::set_default(Warnings(Arc::clone(&warnings)));
    let room = BroadcastRoom::new(1);
    assert!(room.stuck_since(room.finished()));
    assert!(room.stuck_since(room.finished()));
    assert_eq!(warnings.load(Ordering::SeqCst), 1);
    room.progressed();
    assert!(room.stuck_since(room.finished()));
    assert_eq!(warnings.load(Ordering::SeqCst), 2);
}

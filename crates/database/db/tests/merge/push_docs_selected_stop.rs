//! A selected push retries receiver pauses, defers a head the receiver pauses
//! past its deadline, and stops after a stall, lost connection or caller stop,
//! bounded by the work already started
//! (`SelectedPushIsolation.tla`, `DocumentPush.lean` `serialRun`).

use super::push_docs_replay::{ConnectedPeerTransport, ReplyScript};
use db::merge::push_docs_replay::{
    DEFAULT_MAX_CONCURRENT_REPLAY_SENDS, DEFAULT_REPLAY_RATE_LIMIT_BURST,
    DEFAULT_REPLAY_RATE_LIMIT_RATE,
};
use db::merge::{
    document_heads_acknowledged, push_existing_docs_by_id, ReplayPushConfig, SelectedPushStop,
};
use db::{AutoCommitMutator, DB};
use document::Document;
use p2p::message::PushLogReply;
use p2p::transport::PeerId;
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use storage::RegolithStore;

const NOTE_SDL: &str = "type Note { body: String }";

fn note_collection_id() -> String {
    crate::common::schema::parsed(NOTE_SDL).collection_id
}

struct Fixture {
    db: Arc<DB<RegolithStore>>,
    selected: Vec<(String, String)>,
    peer: PeerId,
    schedule_before: Option<bytes::Bytes>,
}

impl Fixture {
    /// `selected` documents to send and `unselected` ones that must stay home,
    /// with a subscription to the peer that is in a long backoff.
    async fn new(selected: usize, unselected: usize) -> Self {
        let db = Arc::new(DB::from_arc(Arc::new(RegolithStore::in_memory().unwrap())).unwrap());
        db.set_network(edge::testing::edge());
        db.add_collection(&defra_core::RequestContext::ambient(), NOTE_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let schema = db.get_collection("Note").unwrap().unwrap().schema_arc();
        let mut ids = Vec::new();
        for index in 0..selected + unselected {
            let mut doc = Document::new(schema.clone());
            doc.set("body", format!("note-{index}")).unwrap();
            ids.push(
                mutator
                    .create("Note", doc)
                    .await
                    .unwrap()
                    .doc_id
                    .to_string(),
            );
        }
        let peer = PeerId::new("receiver".into());
        let info = p2p::ReplicatorInfo::from_raw(
            peer.as_str().to_owned(),
            vec![note_collection_id()],
            vec![],
        );
        let peerstore = db.peerstore();
        peerstore
            .create_replicator(peer.as_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        peerstore
            .record_retry_after(peer.as_str(), Duration::from_secs(600))
            .await
            .unwrap();
        let schedule_before = peerstore.get_retry_info(peer.as_str()).await.unwrap();
        assert!(schedule_before.is_some());
        let selected = ids[..selected]
            .iter()
            .map(|id| ("Note".to_owned(), id.clone()))
            .collect();
        Self {
            db,
            selected,
            peer,
            schedule_before,
        }
    }

    /// A receiver that answers every PushLog it gets, with `script` deciding
    /// the replies it overrides.
    fn receiver(
        &self,
        script: Option<ReplyScript>,
    ) -> (
        ConnectedPeerTransport,
        regolith::sync::BoundedReceiver<p2p::PushLogRequest>,
    ) {
        let (sent, received) = regolith::sync::bounded(4096);
        let mut transport =
            ConnectedPeerTransport::new("sender", self.peer.as_str()).with_replies(true, sent);
        if let Some(script) = script {
            transport = transport.with_reply_script(script);
        }
        (transport, received)
    }

    async fn push(
        &self,
        transport: &ConnectedPeerTransport,
        config: ReplayPushConfig,
        stop: &SelectedPushStop,
    ) -> db::Result<()> {
        push_existing_docs_by_id(
            transport,
            &self.db,
            None,
            &self.peer,
            &self.selected,
            Default::default(),
            config,
            &p2p::EqOnlyFilterMatcher,
            &p2p::sync::HeadHintCarAuthority::default(),
            stop,
        )
        .await
    }

    async fn acknowledged(&self) -> usize {
        let ids: Vec<_> = self.selected.iter().map(|(_, id)| id.clone()).collect();
        document_heads_acknowledged(&self.db, self.peer.as_str(), "Note", &ids)
            .await
            .unwrap()
            .into_iter()
            .filter(|&acknowledged| acknowledged)
            .count()
    }

    /// How many selected documents the call prepared: it persisted serving
    /// authority for their heads, which it does just before starting them.
    async fn prepared(&self) -> usize {
        let peerstore = self.db.peerstore();
        let mut prepared = 0;
        for (_, doc_id) in &self.selected {
            let heads = db::merge::load_document_head_blocks(&self.db, doc_id)
                .await
                .unwrap();
            let mut granted = !heads.is_empty();
            for (cid, _) in heads {
                granted &= peerstore
                    .selected_car_root_allowed(self.peer.as_str(), &cid.to_bytes())
                    .await
                    .unwrap();
            }
            prepared += usize::from(granted);
        }
        prepared
    }

    /// Every attempt, including a retried capacity nack, stays in the selected set.
    fn selected_attempts(
        &self,
        received: &regolith::sync::BoundedReceiver<p2p::PushLogRequest>,
    ) -> Vec<String> {
        let selected: RapidHashSet<_> = self.selected.iter().map(|(_, id)| id.clone()).collect();
        let mut sent = Vec::new();
        while let Some(request) = received.try_recv() {
            assert!(
                selected.contains(&request.doc_id),
                "unselected {} crossed",
                request.doc_id
            );
            sent.push(request.doc_id);
        }
        sent
    }

    /// A transfer without capacity nacks sends each selected document once.
    fn assert_only_selected_sent(
        &self,
        received: &regolith::sync::BoundedReceiver<p2p::PushLogRequest>,
    ) -> RapidHashSet<String> {
        let attempts = self.selected_attempts(received);
        let sent: RapidHashSet<_> = attempts.iter().cloned().collect();
        assert_eq!(
            sent.len(),
            attempts.len(),
            "a head was sent twice without a capacity nack"
        );
        sent
    }

    /// The subscription's retry schedule and markers are what they were.
    async fn assert_subscription_untouched(&self) {
        let peerstore = self.db.peerstore();
        assert_eq!(
            self.schedule_before,
            peerstore.get_retry_info(self.peer.as_str()).await.unwrap()
        );
        assert!(peerstore
            .get_retry_documents(self.peer.as_str())
            .await
            .unwrap()
            .is_empty());
    }
}

fn never_replies() -> ReplyScript {
    Arc::new(|_| Box::pin(futures::future::pending()))
}

fn pause_hint() -> PushLogReply {
    let mut reply = PushLogReply::error("selected-transfer", p2p::error::RATE_LIMITED_MESSAGE);
    reply.retry_after_ms = Some(5);
    reply
}

#[test]
fn a_paced_selection_longer_than_ten_seconds_finishes_in_one_call() {
    workers::block_on(async {
        let fixture = Fixture::new(1200, 0).await;
        let (transport, received) = fixture.receiver(None);
        let started = Instant::now();
        fixture
            .push(&transport, Default::default(), &SelectedPushStop::new())
            .await
            .unwrap();
        let elapsed = started.elapsed();
        let burst = f64::from(DEFAULT_REPLAY_RATE_LIMIT_BURST);
        let paced = Duration::from_secs_f64((1200.0 - burst) / DEFAULT_REPLAY_RATE_LIMIT_RATE);
        assert!(paced > Duration::from_secs(10));
        assert!(
            elapsed + Duration::from_millis(100) >= paced,
            "{elapsed:?} beat the receiver's own token bucket ({paced:?})"
        );
        assert_eq!(fixture.assert_only_selected_sent(&received).len(), 1200);
        let arrivals = transport.arrivals();
        assert_eq!(arrivals.len(), 1200);
        // Arrival jitter is bounded by the sends in flight.
        let slack = DEFAULT_MAX_CONCURRENT_REPLAY_SENDS as f64;
        for (index, at) in arrivals.iter().enumerate() {
            let since = at.duration_since(arrivals[0]).as_secs_f64();
            assert!(
                (index + 1) as f64 <= burst + DEFAULT_REPLAY_RATE_LIMIT_RATE * since + slack,
                "PushLog {index} arrived {since}s in, over the receiver's rate limit"
            );
        }
        assert_eq!(fixture.acknowledged().await, 1200);
        fixture.assert_subscription_untouched().await;
    })
    .unwrap();
}

#[test]
fn a_silent_peer_costs_one_deadline_per_send_slot() {
    workers::block_on(async {
        let fixture = Fixture::new(200, 20).await;
        let (transport, received) = fixture.receiver(Some(never_replies()));
        let deadline = Duration::from_millis(250);
        let started = Instant::now();
        let error = fixture
            .push(
                &transport,
                ReplayPushConfig {
                    send_timeout: deadline,
                    ..Default::default()
                },
                &SelectedPushStop::new(),
            )
            .await
            .unwrap_err();
        let elapsed = started.elapsed();
        assert!(
            error
                .to_string()
                .contains("stopped: replay PushLog timed out"),
            "{error}"
        );
        assert!(
            error.to_string().contains("(0 of 200 acknowledged)"),
            "{error}"
        );
        let attempted = transport.arrivals().len();
        assert!(
            (1..=DEFAULT_MAX_CONCURRENT_REPLAY_SENDS).contains(&attempted),
            "{attempted} PushLogs went to a silent peer"
        );
        // Without the stop the call pays one deadline per eight documents (25).
        assert!(
            elapsed < deadline * 8,
            "a silent peer held the call {elapsed:?}"
        );
        fixture.assert_only_selected_sent(&received);
        assert_eq!(fixture.acknowledged().await, 0);
        // The started tasks and the one the scheduler was preparing: never
        // the rest of the selection.
        let document_slots = ReplayPushConfig::default().max_concurrent_document_tasks;
        assert!(fixture.prepared().await <= document_slots + 1);
        fixture.assert_subscription_untouched().await;
    })
    .unwrap();
}

#[test]
fn a_lost_connection_stops_and_the_next_call_sends_every_selected_head_again() {
    workers::block_on(async {
        let fixture = Fixture::new(120, 40).await;
        let reachable = 30;
        let (dropping, received) = fixture.receiver(Some(Arc::new(move |index| {
            Box::pin(
                async move { (index >= reachable).then_some(Err(p2p::Error::ConnectionClosed)) },
            )
        })));
        let error = fixture
            .push(&dropping, Default::default(), &SelectedPushStop::new())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("stopped: "), "{error}");
        assert!(
            error.to_string().contains("(30 of 120 acknowledged)"),
            "{error}"
        );
        let attempted = dropping.arrivals().len();
        assert!(
            attempted <= reachable + DEFAULT_MAX_CONCURRENT_REPLAY_SENDS,
            "{attempted} PushLogs after the connection dropped at {reachable}"
        );
        fixture.assert_only_selected_sent(&received);
        assert_eq!(fixture.acknowledged().await, reachable);
        fixture.assert_subscription_untouched().await;

        // An independent call proves every current head again.
        let (healthy, received) = fixture.receiver(None);
        fixture
            .push(&healthy, Default::default(), &SelectedPushStop::new())
            .await
            .unwrap();
        assert_eq!(healthy.arrivals().len(), 120);
        assert_eq!(fixture.assert_only_selected_sent(&received).len(), 120);
        assert_eq!(fixture.acknowledged().await, 120);
        fixture.assert_subscription_untouched().await;
    })
    .unwrap();
}

#[test]
fn a_receiver_pause_is_bounded_and_does_not_change_the_subscription() {
    workers::block_on(exercise_pause_budget_case(false, false)).unwrap();
}

/// A receiver that pauses every head: each head is deferred once its own
/// deadline is spent, none stops the call, and every head is tried.
pub(super) async fn exercise_pause_budget_case(stops: bool, ok: bool) {
    let fixture = Fixture::new(16, 0).await;
    let (transport, received) = fixture.receiver(Some(Arc::new(|_| {
        Box::pin(async { Some(Ok(pause_hint())) })
    })));
    let budget = Duration::from_millis(40);
    let started = Instant::now();
    let result = fixture
        .push(
            &transport,
            ReplayPushConfig {
                send_timeout: budget,
                ..Default::default()
            },
            &SelectedPushStop::new(),
        )
        .await;
    assert_eq!(result.is_ok(), ok);
    let error = result.unwrap_err();
    assert_eq!(error.to_string().contains("stopped:"), stops, "{error}");
    assert!(
        started.elapsed() >= budget,
        "a pause must be retried within its allowance"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "same-head pause retries must exhaust their fixed deadline"
    );
    assert!(
        transport.arrivals().len() > 1,
        "a transient capacity reply must be retried"
    );
    let attempts = fixture.selected_attempts(&received);
    assert_eq!(
        attempts.iter().collect::<RapidHashSet<_>>().len(),
        16,
        "a deferred head must leave the rest of the selection to be tried"
    );
    assert!(attempts.len() > 16);
    assert!(
        error.to_string().contains("(0 of 16 acknowledged)"),
        "{error}"
    );
    assert!(error.to_string().contains("deferred"), "{error}");
    assert_eq!(fixture.acknowledged().await, 0);
    fixture.assert_subscription_untouched().await;
}

/// The receiver pauses the first head for longer than its whole deadline
/// (`DocumentPush.lean` `expired_head_leaves_the_rest`). That head is deferred
/// at once; the call does not stop, and the other heads are still sent once
/// the receiver's pause ends.
#[test]
fn a_head_paused_past_its_deadline_fails_alone_and_the_rest_are_sent() {
    workers::block_on(exercise_stop_case("pauseExpired", false, 3, false)).unwrap();
}

/// A call that returns has joined everything it started, so its drop guard
/// is disarmed: the stop stays lowered and the caller may use it again.
#[test]
fn a_finished_selected_call_leaves_its_stop_lowered() {
    workers::block_on(async {
        let fixture = Fixture::new(3, 0).await;
        let stop = SelectedPushStop::new();
        for _ in 0..2 {
            let (transport, _received) = fixture.receiver(None);
            fixture
                .push(&transport, Default::default(), &stop)
                .await
                .unwrap();
            assert!(!stop.is_stopped(), "{:?}", stop.cause());
        }
        assert_eq!(fixture.acknowledged().await, 3);
    })
    .unwrap();
}

#[test]
fn a_raised_stop_ends_scheduling_and_keeps_what_was_acknowledged() {
    workers::block_on(async {
        let fixture = Fixture::new(200, 0).await;
        let stop = SelectedPushStop::new();
        let raise = stop.clone();
        let raised_at = 10;
        let (transport, received) = fixture.receiver(Some(Arc::new(move |index| {
            if index == raised_at {
                raise.stop("the test gave up");
            }
            Box::pin(async { None })
        })));
        let error = fixture
            .push(&transport, Default::default(), &stop)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("stopped: the test gave up"),
            "{error}"
        );
        let attempted = transport.arrivals().len();
        // The raising send and the seven others that already held a send slot.
        assert!(
            attempted <= raised_at + DEFAULT_MAX_CONCURRENT_REPLAY_SENDS,
            "{attempted} PushLogs after the stop at {raised_at}"
        );
        assert_eq!(
            fixture.assert_only_selected_sent(&received).len(),
            attempted
        );
        assert_eq!(fixture.acknowledged().await, attempted);
        let prepared = fixture.prepared().await;
        assert!(
            prepared <= attempted + ReplayPushConfig::default().max_concurrent_document_tasks + 1,
            "{prepared} of 200 documents prepared after the stop at {raised_at}"
        );
        assert!(
            error
                .to_string()
                .contains(&format!("({attempted} of 200 acknowledged)")),
            "{error}"
        );
    })
    .unwrap();
}

#[test]
fn a_stop_reaches_started_tasks_still_waiting_on_the_pacer() {
    workers::block_on(async {
        let fixture = Fixture::new(20, 0).await;
        let stop = SelectedPushStop::new();
        let raise = stop.clone();
        let (transport, received) = fixture.receiver(Some(Arc::new(move |_| {
            raise.stop("the test gave up");
            Box::pin(async { None })
        })));
        // One token now, then one every 200 ms: the other started tasks are
        // paced, not yet sent, when the first reply raises the stop.
        let error = fixture
            .push(
                &transport,
                ReplayPushConfig {
                    per_peer_rate_limit_burst: 1,
                    per_peer_rate_limit_rate: 5.0,
                    ..Default::default()
                },
                &stop,
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("stopped: the test gave up"),
            "{error}"
        );
        assert_eq!(transport.arrivals().len(), 1, "{error}");
        assert_eq!(fixture.assert_only_selected_sent(&received).len(), 1);
        assert_eq!(fixture.acknowledged().await, 1);
    })
    .unwrap();
}

/// One `DocumentPush.lean` stop row: three selected documents through one
/// send slot, the first PushLog ending with `outcome` and the rest
/// acknowledged, must send `sends` PushLogs, stop exactly when `stops` says,
/// and succeed exactly when `ok` says.
pub(super) async fn exercise_stop_case(outcome: &str, stops: bool, sends: usize, ok: bool) {
    let fixture = Fixture::new(3, 2).await;
    let first: Option<p2p::Result<PushLogReply>> = match outcome {
        "acknowledged" => None,
        "refused" => Some(Ok(PushLogReply::error(
            "selected-transfer",
            "receiver refused the head",
        ))),
        "hinted" => Some(Ok(pause_hint())),
        "pauseExpired" => {
            let mut reply = pause_hint();
            reply.retry_after_ms = Some(1000);
            Some(Ok(reply))
        }
        "disconnected" => Some(Err(p2p::Error::ConnectionClosed)),
        "timedOut" => None,
        other => panic!("unknown model outcome: {other}"),
    };
    let silent = outcome == "timedOut";
    let (transport, received) = fixture.receiver(Some(Arc::new(move |index| {
        let first = first.as_ref().map(|reply| match reply {
            Ok(reply) => Ok(reply.clone()),
            Err(_) => Err(p2p::Error::ConnectionClosed),
        });
        Box::pin(async move {
            if index > 0 {
                return None;
            }
            if silent {
                futures::future::pending::<()>().await;
            }
            first
        })
    })));
    let result = fixture
        .push(
            &transport,
            ReplayPushConfig {
                max_concurrent_document_tasks: 1,
                max_concurrent_outbound_pushes: 1,
                send_timeout: Duration::from_millis(200),
                ..Default::default()
            },
            &SelectedPushStop::new(),
        )
        .await;
    assert_eq!(transport.arrivals().len(), sends, "{outcome}: {result:?}");
    assert_eq!(result.is_ok(), ok, "{outcome}: {result:?}");
    let stopped = result
        .as_ref()
        .err()
        .is_some_and(|error| error.to_string().contains("stopped: "));
    assert_eq!(stopped, stops, "{outcome}: {result:?}");
    if outcome == "hinted" {
        assert_eq!(fixture.selected_attempts(&received).len(), sends);
        assert_eq!(fixture.acknowledged().await, 3);
    } else if outcome == "pauseExpired" {
        fixture.assert_only_selected_sent(&received);
        assert_eq!(fixture.acknowledged().await, 2);
        let error = result.unwrap_err();
        assert!(
            error.to_string().contains("(2 of 3 acknowledged)"),
            "{error}"
        );
        assert!(error.to_string().contains("deferred"), "{error}");
    } else {
        fixture.assert_only_selected_sent(&received);
    }
    fixture.assert_subscription_untouched().await;
}

#[test]
fn fresh_heads_receive_fresh_deadlines() {
    workers::block_on(exercise_head_budget_case(3, 100, 60, true)).unwrap();
}

pub(super) async fn exercise_head_budget_case(
    count: usize,
    budget_ms: u64,
    pause_ms: u64,
    ok: bool,
) {
    let fixture = Fixture::new(count, 0).await;
    let (transport, received) = fixture.receiver(Some(Arc::new(move |index| {
        Box::pin(async move {
            if index % 2 == 0 {
                let mut reply = pause_hint();
                reply.retry_after_ms = Some(pause_ms);
                Some(Ok(reply))
            } else {
                None
            }
        })
    })));
    let budget = Duration::from_millis(budget_ms);
    let started = Instant::now();
    let result = fixture
        .push(
            &transport,
            ReplayPushConfig {
                max_concurrent_document_tasks: 1,
                max_concurrent_outbound_pushes: 1,
                send_timeout: budget,
                ..Default::default()
            },
            &SelectedPushStop::new(),
        )
        .await;
    assert_eq!(result.is_ok(), ok, "{result:?}");
    assert!(
        started.elapsed() > budget,
        "the whole selection must outlive one head deadline"
    );
    assert_eq!(transport.arrivals().len(), count * 2);
    assert_eq!(fixture.selected_attempts(&received).len(), count * 2);
    assert_eq!(fixture.acknowledged().await, count);
    fixture.assert_subscription_untouched().await;
}

#[test]
fn a_healthy_large_selection_can_outlive_thirty_seconds_with_capacity_pauses() {
    workers::block_on(async {
        let fixture = Fixture::new(2200, 1).await;
        let (transport, received) = fixture.receiver(Some(Arc::new(|index| {
            Box::pin(async move {
                if index % 51 == 0 {
                    let mut reply = pause_hint();
                    reply.retry_after_ms = Some(1);
                    Some(Ok(reply))
                } else {
                    None
                }
            })
        })));
        let config = ReplayPushConfig::default();
        let head_deadline = config.send_timeout;
        let started = Instant::now();
        fixture
            .push(&transport, config, &SelectedPushStop::new())
            .await
            .unwrap();
        assert!(
            started.elapsed() > head_deadline,
            "native pacing must cross one head deadline"
        );
        assert_eq!(fixture.acknowledged().await, 2200);
        let sent = fixture.selected_attempts(&received);
        assert_eq!(sent.iter().collect::<RapidHashSet<_>>().len(), 2200);
        assert!(
            sent.len() > 2200,
            "the receiver must exercise transient capacity"
        );
        fixture.assert_subscription_untouched().await;
    })
    .unwrap();
}

#[test]
fn first_send_time_counts_toward_the_same_head_deadline() {
    workers::block_on(async {
        let fixture = Fixture::new(1, 0).await;
        let (transport, _) = fixture.receiver(Some(Arc::new(|index| {
            Box::pin(async move {
                if index == 0 {
                    edge::testing::edge().sleep(Duration::from_millis(50)).await;
                    let mut reply = pause_hint();
                    reply.retry_after_ms = Some(50);
                    Some(Ok(reply))
                } else {
                    None
                }
            })
        })));
        let result = fixture
            .push(
                &transport,
                ReplayPushConfig {
                    send_timeout: Duration::from_millis(80),
                    ..Default::default()
                },
                &SelectedPushStop::new(),
            )
            .await;
        assert!(
            result.is_err(),
            "first send plus its pause must use one deadline"
        );
        assert_eq!(fixture.acknowledged().await, 0);
        assert_eq!(transport.arrivals().len(), 1);
        fixture.assert_subscription_untouched().await;
    })
    .unwrap();
}

#[test]
fn cancellation_wakes_a_shared_receiver_pause() {
    workers::block_on(async {
        let fixture = Fixture::new(3, 0).await;
        let (seen, received) = regolith::sync::bounded(1);
        let (transport, _) = fixture.receiver(Some(Arc::new(move |_| {
            let _ = seen.try_send(());
            Box::pin(async {
                let mut reply = pause_hint();
                reply.retry_after_ms = Some(60_000);
                Some(Ok(reply))
            })
        })));
        let stop = SelectedPushStop::new();
        let raised = stop.clone();
        let edge = edge::testing::edge();
        let timer = edge.clone();
        let cancellation = edge.spawn(async move {
            received.recv_async().await.unwrap();
            timer.sleep(Duration::from_millis(20)).await;
            raised.stop("cancel during receiver pause");
        });
        let started = Instant::now();
        let result = fixture.push(&transport, Default::default(), &stop).await;
        cancellation.await.unwrap();
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("cancel during receiver pause"));
        assert!(started.elapsed() < Duration::from_secs(1));
    })
    .unwrap();
}

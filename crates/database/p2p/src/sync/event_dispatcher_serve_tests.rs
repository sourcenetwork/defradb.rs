//! The CAR-serve lane in the dispatcher (#2536): a full lane holds a request
//! for a bounded wait, a freed slot goes to the peer holding the fewest
//! serves, and a request answered busy is one whose wait ran out or that
//! found the waiting room full.

use std::sync::Arc;
use std::time::Duration;

use nuclei::sync::{mpsc, Semaphore};
use regolith::sync::SegQueue;

use super::*;

/// Whether the events [`Lane::until`] has seen are all it waits for.
trait ServesDone: Fn(&[(Serve, DispatchAdmission)]) -> bool {}

impl<CallbackImplementation> ServesDone for CallbackImplementation where
    CallbackImplementation: Fn(&[(Serve, DispatchAdmission)]) -> bool + ?Sized
{
}

const LANE: usize = crate::sync::DEFAULT_MAX_ACTIVE_CAR_SERVES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Serve {
    Recovery(&'static str, usize),
    Inline(usize),
}

impl DispatchEvent for Serve {
    type ServePeer = &'static str;

    fn dispatch_class(&self) -> DispatchClass {
        match self {
            Self::Recovery(..) => DispatchClass::Recovery,
            Self::Inline(_) => DispatchClass::Inline,
        }
    }

    fn serve_peer(&self) -> Option<Self::ServePeer> {
        match self {
            Self::Recovery(peer, _) => Some(peer),
            Self::Inline(_) => None,
        }
    }
}

/// A running dispatcher whose serves from `blocking` hold their slot until
/// `release` gets a permit; every other serve returns at once.
struct Lane {
    tx: mpsc::Sender<Serve>,
    dispatcher: crate::rt::Task<()>,
    diagnostics: Arc<DispatchDiagnostics>,
    started: Arc<Semaphore>,
    release: Arc<Semaphore>,
    finished: Arc<Semaphore>,
    inline_started: Arc<Semaphore>,
    inline_hold: Arc<Semaphore>,
    seen: Arc<SegQueue<(Serve, DispatchAdmission)>>,
}

fn lane(blocking: &'static str) -> Lane {
    let (tx, rx) = mpsc::channel(4 * LANE);
    let diagnostics = Arc::new(DispatchDiagnostics::default());
    let started = Arc::new(Semaphore::new(0));
    let release = Arc::new(Semaphore::new(0));
    let finished = Arc::new(Semaphore::new(0));
    let inline_started = Arc::new(Semaphore::new(0));
    let inline_hold = Arc::new(Semaphore::new(0));
    let seen = Arc::new(SegQueue::new());
    let dispatcher = {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let finished = Arc::clone(&finished);
        let inline_started = Arc::clone(&inline_started);
        let inline_hold = Arc::clone(&inline_hold);
        let seen = Arc::clone(&seen);
        crate::rt::spawn(run_event_dispatcher(
            rx,
            edge::testing::edge(),
            Arc::clone(&diagnostics),
            move |event: Serve, admission| {
                let started = Arc::clone(&started);
                let release = Arc::clone(&release);
                let finished = Arc::clone(&finished);
                let inline_started = Arc::clone(&inline_started);
                let inline_hold = Arc::clone(&inline_hold);
                let seen = Arc::clone(&seen);
                async move {
                    seen.push((event, admission));
                    if event == Serve::Inline(usize::MAX) {
                        inline_started.add_permits(1);
                        inline_hold.acquire().await.unwrap().forget();
                        return;
                    }
                    if matches!(event, Serve::Recovery(peer, _) if peer == blocking)
                        && admission == DispatchAdmission::Admitted
                    {
                        started.add_permits(1);
                        // Forgotten, so each permit `release` gets ends one
                        // serve rather than every serve in turn.
                        release.acquire().await.unwrap().forget();
                        finished.add_permits(1);
                    }
                }
            },
        ))
    };
    Lane {
        tx,
        dispatcher,
        diagnostics,
        started,
        release,
        finished,
        inline_started,
        inline_hold,
        seen,
    }
}

impl Lane {
    async fn fill(&self, peer: &'static str) {
        for index in 0..LANE {
            self.tx.send(Serve::Recovery(peer, index)).await.unwrap();
        }
        crate::rt::time::timeout(
            Duration::from_secs(1),
            self.started.acquire_many(LANE as u32),
        )
        .await
        .expect("the lane fills")
        .unwrap()
        .forget();
    }

    /// The events handled so far, waiting up to five seconds until `done` holds.
    async fn until<F>(&self, done: F) -> Vec<(Serve, DispatchAdmission)>
    where
        F: ServesDone,
    {
        let mut events = Vec::new();
        crate::rt::time::timeout(Duration::from_secs(5), async {
            loop {
                while let Some(event) = self.seen.pop() {
                    events.push(event);
                }
                if done(&events) {
                    break;
                }
                crate::rt::yield_now().await;
            }
        })
        .await
        .expect("the dispatcher handles the expected events");
        events
    }

    async fn stop(self) {
        self.release.add_permits(4 * LANE);
        drop(self.tx);
        self.dispatcher.join().await.unwrap();
    }
}

#[nuclei::test(threads = 0)]
async fn a_serve_that_finds_the_lane_full_waits_for_a_slot() {
    let lane = lane("hub");
    lane.fill("hub").await;
    lane.tx.send(Serve::Recovery("spoke", 0)).await.unwrap();
    lane.until(|_| lane.diagnostics.snapshot().waiting_recovery == 1)
        .await;

    lane.release.add_permits(1);
    let events = lane
        .until(|events| {
            events.contains(&(Serve::Recovery("spoke", 0), DispatchAdmission::Admitted))
        })
        .await;
    assert!(
        !events
            .iter()
            .any(|(_, admission)| *admission != DispatchAdmission::Admitted),
        "a serve whose slot frees within the wait is never answered busy"
    );
    let snapshot = lane.diagnostics.snapshot();
    assert_eq!(snapshot.recovery_capacity, LANE);
    assert_eq!(snapshot.recovery_waited_total, 1);
    assert_eq!(snapshot.waiting_recovery_high_water, 1);
    assert_eq!(snapshot.recovery_saturated_total, 0);
    lane.stop().await;
}

#[nuclei::test(threads = 0)]
async fn a_wait_that_runs_out_is_answered_busy() {
    let lane = lane("hub");
    lane.fill("hub").await;
    lane.tx.send(Serve::Recovery("spoke", 0)).await.unwrap();

    lane.until(|events| {
        events.contains(&(Serve::Recovery("spoke", 0), DispatchAdmission::Saturated))
    })
    .await;
    let snapshot = lane.diagnostics.snapshot();
    assert_eq!(snapshot.active_recovery, LANE);
    assert_eq!(snapshot.waiting_recovery, 0);
    assert_eq!(snapshot.recovery_wait_expired_total, 1);
    assert_eq!(snapshot.recovery_saturated_total, 1);
    assert_eq!(snapshot.admission_saturated_total, 0);
    assert_eq!(snapshot.saturated_total, 1);
    lane.stop().await;
}

#[nuclei::test(threads = 0)]
async fn a_release_answers_a_waiter_that_ran_out_before_the_timer() {
    let lane = lane("hub");
    lane.fill("hub").await;
    lane.tx.send(Serve::Recovery("spoke", 0)).await.unwrap();
    lane.until(|_| lane.diagnostics.snapshot().waiting_recovery == 1)
        .await;

    lane.tx.send(Serve::Inline(usize::MAX)).await.unwrap();
    crate::rt::time::timeout(Duration::from_secs(1), lane.inline_started.acquire())
        .await
        .expect("the dispatcher holds the inline event")
        .unwrap()
        .forget();

    crate::rt::time::sleep(CAR_SERVE_WAIT + Duration::from_millis(50)).await;
    lane.release.add_permits(1);
    crate::rt::time::timeout(Duration::from_secs(1), lane.finished.acquire())
        .await
        .expect("the released serve ends")
        .unwrap()
        .forget();
    crate::rt::time::sleep(Duration::from_millis(10)).await;
    lane.inline_hold.add_permits(1);

    let events = lane
        .until(|events| {
            events.contains(&(Serve::Recovery("spoke", 0), DispatchAdmission::Saturated))
        })
        .await;
    assert!(
        !events.contains(&(Serve::Recovery("spoke", 0), DispatchAdmission::Admitted)),
        "a waiter past its deadline is answered busy instead of granted"
    );
    let snapshot = lane.diagnostics.snapshot();
    assert_eq!(snapshot.recovery_wait_expired_total, 1);
    assert_eq!(snapshot.waiting_recovery, 0);
    assert_eq!(
        lane.diagnostics.serve_release_expiries(),
        1,
        "the release path, not the timer path, answers the waiter"
    );
    lane.stop().await;
}

#[nuclei::test(threads = 0)]
async fn a_freed_slot_goes_to_the_peer_holding_the_fewest_serves() {
    let lane = lane("hog");
    lane.fill("hog").await;
    lane.tx.send(Serve::Recovery("hog", LANE)).await.unwrap();
    lane.tx.send(Serve::Recovery("spoke", 0)).await.unwrap();
    lane.until(|_| lane.diagnostics.snapshot().waiting_recovery == 2)
        .await;

    lane.release.add_permits(1);
    let events = lane
        .until(|events| {
            events.contains(&(Serve::Recovery("hog", LANE), DispatchAdmission::Admitted))
        })
        .await;
    let position = |serve| {
        events
            .iter()
            .position(|event| *event == (serve, DispatchAdmission::Admitted))
            .unwrap()
    };
    assert!(
        position(Serve::Recovery("spoke", 0)) < position(Serve::Recovery("hog", LANE)),
        "the spoke holding no serve goes before the older request of the hog"
    );
    lane.stop().await;
}

#[nuclei::test(threads = 0)]
async fn a_peer_past_its_share_of_the_waiting_room_is_answered_busy_at_once() {
    let share = (LANE / 4).max(1);
    let lane = lane("hub");
    lane.fill("hub").await;
    for index in 0..=share {
        lane.tx.send(Serve::Recovery("spoke", index)).await.unwrap();
    }

    let events = lane
        .until(|events| {
            events.contains(&(
                Serve::Recovery("spoke", share),
                DispatchAdmission::Saturated,
            ))
        })
        .await;
    assert_eq!(
        events
            .iter()
            .find(|(_, admission)| *admission == DispatchAdmission::Saturated),
        Some(&(
            Serve::Recovery("spoke", share),
            DispatchAdmission::Saturated
        )),
        "the request past the peer's share is answered before any wait runs out"
    );
    assert!(lane.diagnostics.snapshot().waiting_recovery_high_water >= share);
    lane.stop().await;
}

#[nuclei::test(threads = 0)]
async fn draining_other_events_keeps_one_wait_timer_armed() {
    let lane = lane("hub");
    lane.fill("hub").await;
    lane.tx.send(Serve::Recovery("spoke", 0)).await.unwrap();
    lane.until(|_| lane.diagnostics.snapshot().waiting_recovery == 1)
        .await;
    let armed = lane.diagnostics.serve_deadline_arms();

    for index in 0..32 {
        lane.tx.send(Serve::Inline(index)).await.unwrap();
    }
    lane.until(|events| {
        events
            .iter()
            .filter(|event| matches!(event, (Serve::Inline(_), DispatchAdmission::Admitted)))
            .count()
            == 32
    })
    .await;

    assert_eq!(
        lane.diagnostics.serve_deadline_arms(),
        armed,
        "draining non-serving events must not rebuild the waiter's timer"
    );
    lane.stop().await;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Busy {
    Serve(usize),
    Request(usize),
    Gossip(usize),
}

impl DispatchEvent for Busy {
    type ServePeer = ();

    fn dispatch_class(&self) -> DispatchClass {
        match self {
            Self::Serve(_) => DispatchClass::Recovery,
            Self::Request(_) | Self::Gossip(_) => DispatchClass::Admission,
        }
    }

    fn kept_when_refused(&self) -> bool {
        matches!(self, Self::Gossip(_))
    }

    fn serve_peer(&self) -> Option<Self::ServePeer> {
        matches!(self, Self::Serve(_)).then_some(())
    }
}

/// A gossip head waiting for a refusal worker holds the transport queue back,
/// not the CAR lane: a waiting serve whose wait runs out meanwhile is answered
/// busy on time, before the head's own wait ends.
#[nuclei::test(threads = 0)]
async fn a_serve_wait_runs_out_while_a_gossip_head_waits_for_a_refusal_worker() {
    let (tx, rx) = mpsc::channel(4 * LANE + MAX_ACTIVE_REQUESTS);
    let diagnostics = Arc::new(DispatchDiagnostics::default());
    let hold = Arc::new(Semaphore::new(0));
    let started = Arc::new(Semaphore::new(0));
    let seen = Arc::new(SegQueue::new());
    let dispatcher = {
        let hold = Arc::clone(&hold);
        let started = Arc::clone(&started);
        let seen = Arc::clone(&seen);
        crate::rt::spawn(run_event_dispatcher(
            rx,
            edge::testing::edge(),
            Arc::clone(&diagnostics),
            move |event: Busy, admission| {
                let hold = Arc::clone(&hold);
                let started = Arc::clone(&started);
                let seen = Arc::clone(&seen);
                async move {
                    seen.push((event, admission));
                    match (event, admission) {
                        (Busy::Serve(_) | Busy::Request(_), DispatchAdmission::Admitted)
                        | (Busy::Gossip(_), DispatchAdmission::Saturated) => {
                            started.add_permits(1);
                            let _permit = hold.acquire().await.unwrap();
                        }
                        _ => {}
                    }
                }
            },
        ))
    };
    let busy = LANE + MAX_ACTIVE_REQUESTS + MAX_ACTIVE_GOSSIP_REFUSALS;
    for index in 0..LANE {
        tx.send(Busy::Serve(index)).await.unwrap();
    }
    for index in 0..MAX_ACTIVE_REQUESTS {
        tx.send(Busy::Request(index)).await.unwrap();
    }
    for index in 0..MAX_ACTIVE_GOSSIP_REFUSALS {
        tx.send(Busy::Gossip(index)).await.unwrap();
    }
    crate::rt::time::timeout(Duration::from_secs(5), started.acquire_many(busy as u32))
        .await
        .expect("every serve, request and refusal worker is busy")
        .unwrap()
        .forget();
    tx.send(Busy::Serve(LANE)).await.unwrap();
    tx.send(Busy::Gossip(MAX_ACTIVE_GOSSIP_REFUSALS))
        .await
        .unwrap();

    let dropped_when_busy = crate::rt::time::timeout(Duration::from_secs(10), async {
        loop {
            while let Some(event) = seen.pop() {
                if event == (Busy::Serve(LANE), DispatchAdmission::Saturated) {
                    return diagnostics.snapshot().gossip_refusals_dropped_total;
                }
            }
            crate::rt::yield_now().await;
        }
    })
    .await
    .expect("the waiting serve is answered busy");
    assert_eq!(
        dropped_when_busy, 0,
        "the serve was answered busy only after the gossip head's wait ended"
    );
    let snapshot = diagnostics.snapshot();
    assert_eq!(
        snapshot.admission_saturated_total,
        MAX_ACTIVE_GOSSIP_REFUSALS as u64 + 1,
        "every refused gossip head counts as admission saturation"
    );
    assert_eq!(
        snapshot.saturated_total,
        snapshot.admission_saturated_total + snapshot.recovery_saturated_total
    );

    hold.add_permits(2 * busy);
    drop(tx);
    dispatcher.join().await.unwrap();
}

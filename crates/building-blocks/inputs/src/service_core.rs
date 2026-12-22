//! Non-generic core shared by every [`crate::Service`]: configuration,
//! runtime, in-flight semaphore, retry loop, deadline waits, inline batch
//! execution, and lane driving.

use std::fmt;
use std::future::Future;
use std::hash::BuildHasher;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSend};
use futures::StreamExt;
use futures_lite::FutureExt;
use rapidhash::fast::RandomState;
use regolith::sync::{Event, Semaphore};

use crate::config::Config;
use crate::network::Runtime;
use crate::retry::Jitter;
use crate::stats::Stats;

/// What one fetch attempt decided for the retry loop.
pub(crate) enum RoundTripStep {
    /// Finished with answers or an answer-count mismatch recorded in the driver.
    Finished,
    /// Source returned an error recorded in the driver; the loop checks whether
    /// attempts remain and whether the source considers it retryable.
    Error,
}

/// Type-erased fetch attempt driven by [`ServiceCore::run_round_trip`].
///
/// The driver holds the `MaybeBoxFuture` returned by `Source::fetch` directly
/// so retrying adds no second heap box around an already-boxed fetch future.
pub(crate) trait RoundTripAttempt: MaybeSend {
    fn source_name(&self) -> &'static str;
    fn key_count(&self) -> usize;
    fn start_attempt(&mut self);
    fn poll_attempt(&mut self, cx: &mut Context<'_>) -> Poll<RoundTripStep>;
    fn clear_attempt(&mut self);
    fn is_retryable(&self) -> bool;
    fn on_deadline(&mut self, deadline: Duration);
    fn on_panic(&mut self);
    fn format_retry_error(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type DynEventIter<'a> = dyn Iterator<Item = &'a Event> + Send + 'a;
#[cfg(target_arch = "wasm32")]
pub(crate) type DynEventIter<'a> = dyn Iterator<Item = &'a Event> + 'a;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type DynRoundTripAttempt<'a> = dyn RoundTripAttempt + Send + 'a;
#[cfg(target_arch = "wasm32")]
pub(crate) type DynRoundTripAttempt<'a> = dyn RoundTripAttempt + 'a;

/// Callback invoked by [`ServiceCore::run_inline_batches`] as each chunk completes.
pub(crate) trait InlineBatchFinished: MaybeSend {
    fn on_finished(&mut self);
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type DynInlineBatchFinished<'a> = dyn InlineBatchFinished + Send + 'a;
#[cfg(target_arch = "wasm32")]
pub(crate) type DynInlineBatchFinished<'a> = dyn InlineBatchFinished + 'a;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type BoxedDriveState = Box<dyn DriveState + Send>;
#[cfg(target_arch = "wasm32")]
pub(crate) type BoxedDriveState = Box<dyn DriveState>;

/// Type-erased lane state driven by [`Driving`].
pub(crate) trait DriveState: MaybeSend + 'static {
    fn take_batch(&mut self, max_batch: usize) -> bool;
    fn release_lane(&mut self);
    fn reclaim_if_waiting(&mut self, flights_per_group: usize) -> bool;
    fn remove_lane_if_idle(&mut self);
    fn run_round_trip<'a>(&'a mut self, core: &'a ServiceCore) -> MaybeBoxFuture<'a, ()>;
    fn deliver(&mut self, trip: u64);
    fn close_remaining(&mut self, drain_lane: bool);
}

struct RetryError<'a>(&'a DynRoundTripAttempt<'a>);

impl fmt::Display for RetryError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.format_retry_error(f)
    }
}

/// Polls the driver's in-flight `Source::fetch` future and drops it if
/// cancelled (deadline) or panicked.
struct PollAttempt<'a, 'b> {
    driver: &'a mut DynRoundTripAttempt<'b>,
}

impl Future for PollAttempt<'_, '_> {
    type Output = RoundTripStep;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.driver.poll_attempt(cx)
    }
}

impl Drop for PollAttempt<'_, '_> {
    fn drop(&mut self) {
        self.driver.clear_attempt();
    }
}

/// Non-generic runtime state and async machinery shared across all `Source`
/// implementations.
pub(crate) struct ServiceCore {
    pub(crate) config: Config,
    pub(crate) runtime: Runtime,
    pub(crate) in_flight: Semaphore,
    pub(crate) trips: AtomicU64,
    pub(crate) jitter: Jitter,
    pub(crate) stats: Stats,
}

impl ServiceCore {
    #[inline(never)]
    pub(crate) fn new(config: Config, runtime: Runtime) -> Self {
        let config = config.normalized();
        let seed = RandomState::default().hash_one(runtime.now());
        Self {
            in_flight: Semaphore::new(config.max_in_flight),
            config,
            runtime,
            trips: AtomicU64::new(0),
            jitter: Jitter::new(seed),
            stats: Stats::default(),
        }
    }

    pub(crate) fn next_trip(&self) -> u64 {
        self.trips.fetch_add(1, Ordering::Relaxed) + 1
    }

    #[inline(never)]
    pub(crate) fn record_failure(
        &self,
        input: &'static str,
        keys: usize,
        error: &dyn fmt::Display,
    ) {
        Stats::add(&self.stats.failures, 1);
        tracing::debug!(
            input,
            keys,
            %error,
            "remote input request ended without answers"
        );
    }

    #[inline(never)]
    pub(crate) fn finish_wait(&self, start: u64, trips: u64) {
        self.stats
            .wait_micros
            .record(self.runtime.now().saturating_sub(start));
        self.stats.trips_per_call.record(trips);
    }

    /// Waits for every event in `events`, together bounded by the configured
    /// deadline from `start`.
    #[inline(never)]
    pub(crate) async fn wait_events<'a>(&self, events: &mut DynEventIter<'a>, start: u64) {
        let mut timer = None;
        let mut expired = false;
        for done in events {
            if expired || done.is_set() {
                continue;
            }
            let Some(network) = &self.runtime.network else {
                done.wait().await;
                continue;
            };
            let left = micros(self.config.deadline)
                .saturating_sub(self.runtime.now().saturating_sub(start));
            let timer = timer.get_or_insert_with(|| network.sleep(Duration::from_micros(left)));
            let settled = async {
                done.wait().await;
                true
            }
            .or(async {
                timer.await;
                false
            })
            .await;
            expired = !settled;
        }
    }

    /// One batch's round trips: the first, then retries while the source
    /// allows them and the deadline leaves time.
    #[inline(never)]
    pub(crate) async fn run_round_trip(&self, driver: &mut DynRoundTripAttempt<'_>) {
        let started = self.runtime.now();
        let budget = micros(self.config.deadline);
        let count = driver.key_count();
        Stats::add(&self.stats.fetched, count as u64);
        self.stats.batch_sizes.record(count as u64);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let remaining = budget.saturating_sub(self.runtime.now().saturating_sub(started));
            if remaining == 0 {
                driver.on_deadline(self.config.deadline);
                return;
            }
            Stats::add(&self.stats.round_trips, 1);
            if attempt > 1 {
                Stats::add(&self.stats.retries, 1);
            }
            let sent = self.runtime.now();
            driver.start_attempt();
            let outcome = {
                let fetch = AssertUnwindSafe(PollAttempt { driver }).catch_unwind();
                match &self.runtime.network {
                    Some(network) => {
                        let timer = network.sleep(Duration::from_micros(remaining));
                        async { Some(fetch.await) }
                            .or(async {
                                timer.await;
                                None
                            })
                            .await
                    }
                    None => Some(fetch.await),
                }
            };
            self.stats
                .round_trip_micros
                .record(self.runtime.now().saturating_sub(sent));
            match outcome {
                None => {
                    driver.on_deadline(self.config.deadline);
                    return;
                }
                Some(Err(_panic)) => {
                    tracing::warn!(
                        input = driver.source_name(),
                        "a remote input request panicked"
                    );
                    driver.on_panic();
                    return;
                }
                Some(Ok(RoundTripStep::Finished)) => return,
                Some(Ok(RoundTripStep::Error)) => {}
            }
            let left = budget.saturating_sub(self.runtime.now().saturating_sub(started));
            if attempt >= self.config.attempts || !driver.is_retryable() || left == 0 {
                return;
            }
            let wait = self
                .jitter
                .backoff(&self.config, attempt)
                .min(Duration::from_micros(left));
            tracing::debug!(
                input = driver.source_name(),
                attempt,
                wait_micros = wait.as_micros() as u64,
                error = %RetryError(driver),
                "remote input request failed; retrying"
            );
            if let Some(network) = &self.runtime.network {
                network.sleep(wait).await;
            }
        }
    }

    /// Runs inline batches up to `flights_per_group` concurrently, notifying
    /// `finished` as each chunk completes so its flights settle in completion
    /// order.
    #[inline(never)]
    pub(crate) async fn run_inline_batches<'a>(
        &self,
        batches: Vec<MaybeBoxFuture<'a, ()>>,
        finished: &mut DynInlineBatchFinished<'_>,
    ) -> u64 {
        let stream = futures::stream::iter(batches).buffer_unordered(self.config.flights_per_group);
        let mut stream = std::pin::pin!(stream);
        let mut trips = 0u64;
        while stream.next().await.is_some() {
            trips += 1;
            finished.on_finished();
        }
        trips
    }
}

/// One round-trip slot of a lane, claimed before its task is spawned.
///
/// Dropped mid-round-trip (its runtime stopping), it settles the batch it
/// carried as [`crate::Error::Closed`] and frees its slot. Dropped before it
/// ever ran (a runtime that refused the task), it also settles the keys
/// waiting in its lane, which no round trip would take. No waiter or lane is
/// left behind.
pub(crate) struct Driving {
    core: Arc<ServiceCore>,
    state: BoxedDriveState,
    holding: bool,
    started: bool,
}

impl Driving {
    pub(crate) fn new(core: Arc<ServiceCore>, state: BoxedDriveState) -> Self {
        Self {
            core,
            state,
            holding: true,
            started: false,
        }
    }

    #[inline(never)]
    pub(crate) fn spawn(self) {
        let network = self.core.runtime.network.clone();
        match network {
            Some(network) => network.spawn(Box::pin(self.run())),
            // Never reached: an inline service runs no lanes. Dropped, the
            // claim settles its lane's keys as closed.
            None => drop(self),
        }
    }

    /// Takes the lane's oldest waiting keys, makes their round trip, settles
    /// their flights, and goes on while keys wait.
    #[inline(never)]
    async fn run(mut self) {
        self.started = true;
        let core = Arc::clone(&self.core);
        loop {
            if !self.state.take_batch(core.config.max_batch) {
                self.holding = false;
                self.state.release_lane();
                // A key pushed after the take saw the slot taken and left
                // its round trip to this one.
                if self.state.reclaim_if_waiting(core.config.flights_per_group) {
                    self.holding = true;
                    continue;
                }
                self.state.remove_lane_if_idle();
                return;
            }
            let trip = core.next_trip();
            {
                let _permit = core.in_flight.acquire(1).await;
                self.state.run_round_trip(&core).await;
            }
            self.state.deliver(trip);
        }
    }
}

impl Drop for Driving {
    fn drop(&mut self) {
        if self.holding {
            self.state.release_lane();
        }
        self.state.close_remaining(!self.started);
    }
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

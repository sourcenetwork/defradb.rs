//! A service: one input kind's remote side behind single-flight, batching, a
//! byte-bounded cache, deadlines, retries, an in-flight cap and metrics.
//!
//! A caller's keys go through the cache, then the flight map: a key already
//! in flight is joined, a new one gets a flight and waits in its group's
//! lane. Round trips run as tasks on the service's network, each taking the
//! oldest waiting keys of a lane, so keys that arrive while one is in flight
//! ride the next. Callers suspend on their flights' events until the answers
//! come or their deadline passes; giving up cancels nothing others share.

use std::fmt;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use defra_core::thread_bounds::MaybeBoxFuture;
use rapidhash::fast::{RandomState, RapidHashSet};
use regolith::sync::{HopscotchMap, SegQueue};

use crate::cache::Cache;
use crate::config::Config;
use crate::error::Error;
use crate::flight::{Answer, Flight};
use crate::lane::Lane;
use crate::network::Runtime;
use crate::service_core::{
    DriveState, Driving, InlineBatchFinished, RoundTripAttempt, RoundTripStep, ServiceCore,
};
use crate::source::{Answers, Source};
use crate::stats::Stats;

type ResultOf<S> = crate::Result<<S as Source>::Value, <S as Source>::Error>;
type FlightOf<S> = Arc<Flight<<S as Source>::Value, <S as Source>::Error>>;
type LaneOf<S> = Arc<Lane<<S as Source>::Key>>;
/// What one round trip came back with: an answer per key, or why none came.
type OutcomeOf<S> =
    Result<Vec<Result<<S as Source>::Value, <S as Source>::Error>>, Error<<S as Source>::Error>>;
/// One inline call's keys by group, each with its place in the call.
type GroupsOf<S> = Vec<(<S as Source>::Group, Vec<(usize, <S as Source>::Key)>)>;
/// One completed inline chunk before its caller records and settles it.
type InlineChunkDone<S> = (Vec<<S as Source>::Key>, u64, OutcomeOf<S>);

/// One input kind's service. Cloning shares it.
pub struct Service<S>
where
    S: Source,
{
    inner: Arc<Inner<S>>,
}

impl<S> Clone for Service<S>
where
    S: Source,
{
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

struct Inner<S>
where
    S: Source,
{
    source: S,
    core: Arc<ServiceCore>,
    flights: HopscotchMap<S::Key, FlightOf<S>, RandomState>,
    lanes: HopscotchMap<S::Group, LaneOf<S>, RandomState>,
    cache: Cache<S::Key, S::Value>,
}

enum Slot<S>
where
    S: Source,
{
    Ready(ResultOf<S>),
    Waiting(FlightOf<S>),
}

impl<S> Service<S>
where
    S: Source,
{
    /// A service over `source`, running its round trips on `runtime`.
    // `Runtime` holds `dyn Network`, which wasm32 does not require to be `Send + Sync`.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn new(source: S, config: Config, runtime: Runtime) -> Self {
        let core = Arc::new(ServiceCore::new(config, runtime));
        let cache = Cache::new(core.config.cache_bytes, core.config.ttl);
        Self {
            inner: Arc::new(Inner {
                source,
                core,
                cache,
                flights: HopscotchMap::with_hasher(RandomState::default()),
                lanes: HopscotchMap::with_hasher(RandomState::default()),
            }),
        }
    }

    /// `key`'s answer.
    pub async fn get(&self, key: S::Key) -> crate::Result<S::Value, S::Error> {
        self.get_many(vec![key])
            .await
            .into_iter()
            .next()
            .unwrap_or(Err(Error::Answers {
                expected: 1,
                got: 0,
            }))
    }

    /// The answers for `keys`, in their order. Keys not cached or in flight
    /// go out together, in as few round trips as the batch cap allows.
    pub async fn get_many(&self, keys: Vec<S::Key>) -> Vec<crate::Result<S::Value, S::Error>> {
        let inner = &self.inner;
        if inner.core.runtime.network.is_none() {
            return inner.inline(keys).await;
        }
        let start = inner.core.runtime.now();
        Stats::add(&inner.core.stats.requests, keys.len() as u64);
        let mut touched: Vec<(S::Group, LaneOf<S>)> = Vec::new();
        let slots: Vec<Slot<S>> = keys
            .into_iter()
            .map(|key| inner.slot(key, start, &mut touched))
            .collect();
        for (group, lane) in touched {
            inner.pump(group, lane);
        }
        inner.wait(slots, start).await
    }

    /// Starts the round trips `keys` need, without waiting for them: their
    /// answers land in the cache (where the source allows), and a later
    /// [`get_many`](Self::get_many) of a key still in flight joins it.
    /// Inline, with nothing to run them in the background, it does nothing:
    /// the later call fetches them.
    pub fn prefetch(&self, keys: Vec<S::Key>) {
        let inner = &self.inner;
        if inner.core.runtime.network.is_none() {
            return;
        }
        let now = inner.core.runtime.now();
        Stats::add(&inner.core.stats.requests, keys.len() as u64);
        let mut touched: Vec<(S::Group, LaneOf<S>)> = Vec::new();
        for key in keys {
            inner.slot(key, now, &mut touched);
        }
        for (group, lane) in touched {
            inner.pump(group, lane);
        }
    }

    /// `key`'s cached answer, without asking the remote side.
    pub fn cached(&self, key: &S::Key) -> Option<S::Value> {
        self.inner.cache.get(key, self.inner.core.runtime.now())
    }

    /// Caches an answer learned another way (a key this node just made),
    /// when the source allows caching it.
    pub fn remember(&self, key: S::Key, value: S::Value) -> bool {
        let inner = &self.inner;
        let Some(bytes) = inner.source.cache_bytes(&key, &value) else {
            return false;
        };
        let generation = inner.cache.generation();
        inner
            .cache
            .insert(key, value, bytes, inner.core.runtime.now(), generation)
    }

    /// Drops every cached answer whose key matches, and keeps answers
    /// fetched in the meantime from being cached. Returns how many.
    pub fn invalidate<F>(&self, matches: F) -> usize
    where
        F: InvalidateCallback<S>,
    {
        self.inner.cache.invalidate(matches)
    }

    /// The service's metrics.
    pub fn stats(&self) -> &Stats {
        &self.inner.core.stats
    }

    /// The runtime its round trips run on.
    pub fn runtime(&self) -> &Runtime {
        &self.inner.core.runtime
    }

    /// The bytes the cache holds now.
    pub fn cache_bytes(&self) -> usize {
        self.inner.cache.bytes()
    }

    /// The remote side.
    pub fn source(&self) -> &S {
        &self.inner.source
    }

    /// The bounds the service runs with.
    pub fn config(&self) -> &Config {
        &self.inner.core.config
    }
}

impl<S> Inner<S>
where
    S: Source,
{
    /// Where `key`'s answer comes from: the cache, a flight in progress, or
    /// a new flight queued in its group's lane.
    fn slot(&self, key: S::Key, now: u64, touched: &mut Vec<(S::Group, LaneOf<S>)>) -> Slot<S> {
        if let Some(value) = self.cache.get(&key, now) {
            Stats::add(&self.core.stats.cache_hits, 1);
            return Slot::Ready(Ok(value));
        }
        let fresh: FlightOf<S> = Arc::new(Flight::new(self.cache.generation()));
        if let Some(existing) = self
            .flights
            .insert_if_absent(key.clone(), Arc::clone(&fresh))
        {
            Stats::add(&self.core.stats.joined, 1);
            return Slot::Waiting(existing);
        }
        // Cached between the probe and the claim: settle the new flight
        // with it, for anyone who joined it meanwhile.
        if let Some(value) = self.cache.get(&key, now) {
            fresh.settle(Answer {
                result: Ok(value.clone()),
                trip: 0,
            });
            self.flights
                .remove_if(&key, |flight| Arc::ptr_eq(flight, &fresh));
            Stats::add(&self.core.stats.cache_hits, 1);
            return Slot::Ready(Ok(value));
        }
        let group = self.source.group(&key);
        let lane = self
            .lanes
            .get_or_insert(group.clone(), Arc::new(Lane::new()));
        lane.push(key);
        if !touched.iter().any(|(_, seen)| Arc::ptr_eq(seen, &lane)) {
            touched.push((group, lane));
        }
        Slot::Waiting(fresh)
    }

    /// Starts round trips for `lane`'s waiting keys, as many as its slots
    /// and its batches allow. The keys a caller pushed are always driven:
    /// either here, or by a round trip in flight that takes them next.
    fn pump(self: &Arc<Self>, group: S::Group, lane: LaneOf<S>) {
        let batches = lane.waiting().div_ceil(self.core.config.max_batch).max(1);
        for _ in 0..batches {
            if !lane.claim(self.core.config.flights_per_group) {
                // A sender can hold this lane across its removal and push
                // after the last driver drained it. No driver can reclaim it.
                if lane.retired() {
                    self.close_keys(lane.take(usize::MAX));
                }
                return;
            }
            let state = Box::new(LaneDriveState {
                inner: Arc::clone(self),
                group: group.clone(),
                lane: Arc::clone(&lane),
                batch: Vec::new(),
                outcome: None,
            });
            Driving::new(Arc::clone(&self.core), state).spawn();
        }
    }

    /// One batch's round trips: the first, then retries while the source
    /// allows them and the deadline leaves time.
    async fn round_trip(
        &self,
        group: &S::Group,
        keys: &[S::Key],
    ) -> Result<Vec<Result<S::Value, S::Error>>, Error<S::Error>> {
        let mut driver = BorrowedRoundTrip {
            source: &self.source,
            group,
            keys,
            in_flight: None,
            outcome: None,
        };
        self.core.run_round_trip(&mut driver).await;
        driver.outcome.unwrap_or(Err(Error::Closed))
    }

    /// Settles a round trip's keys in two passes: every answer is recorded
    /// (and cached) first, then every flight is released, so a waiter woken
    /// by any release of the batch finds the whole batch answered.
    fn deliver(&self, keys: Vec<S::Key>, outcome: OutcomeOf<S>, trip: u64) {
        let answers = self.answers(keys.len(), outcome);
        self.settle_all(keys, answers, trip);
    }

    /// One answer per key of a round trip that ended with `outcome`.
    fn answers(&self, count: usize, outcome: OutcomeOf<S>) -> Vec<ResultOf<S>> {
        match outcome {
            Ok(answers) => answers
                .into_iter()
                .map(|answer| answer.map_err(Error::Source))
                .collect(),
            Err(error) => {
                self.core.record_failure(self.source.name(), count, &error);
                (0..count).map(|_| Err(error.clone())).collect()
            }
        }
    }

    /// Caches `key`'s answer where the source allows, unless an invalidation
    /// began since `generation`.
    fn cache_answer(&self, key: &S::Key, result: &ResultOf<S>, now: u64, generation: u64) {
        let Ok(value) = result else {
            return;
        };
        if let Some(bytes) = self.source.cache_bytes(key, value) {
            if self
                .cache
                .insert(key.clone(), value.clone(), bytes, now, generation)
            {
                Stats::add(&self.core.stats.cached, 1);
            }
        }
    }

    /// An inline call: the keys not cached go out from this task, batched by
    /// group, with nothing spawned and no timer read. A key another inline
    /// call is fetching is waited for, not asked again; if that call is
    /// dropped before its answer comes, the key is fetched here.
    #[inline(never)]
    async fn inline(&self, keys: Vec<S::Key>) -> Vec<ResultOf<S>> {
        let start = self.core.runtime.now();
        Stats::add(&self.core.stats.requests, keys.len() as u64);
        let mut results: Vec<Option<ResultOf<S>>> = (0..keys.len()).map(|_| None).collect();
        let mut pending: Vec<(usize, S::Key)> = keys.into_iter().enumerate().collect();
        let mut trips = 0u64;
        while !pending.is_empty() {
            let generation = self.cache.generation();
            let mut owned = Owned {
                inner: self,
                flights: Vec::new(),
            };
            let mut joined = Vec::new();
            let mut groups: GroupsOf<S> = Vec::new();
            for (index, key) in pending.drain(..) {
                if let Some(value) = self.cache.get(&key, start) {
                    Stats::add(&self.core.stats.cache_hits, 1);
                    results[index] = Some(Ok(value));
                    continue;
                }
                let fresh: FlightOf<S> = Arc::new(Flight::new(generation));
                if let Some(existing) = self
                    .flights
                    .insert_if_absent(key.clone(), Arc::clone(&fresh))
                {
                    Stats::add(&self.core.stats.joined, 1);
                    joined.push((index, key, existing));
                    continue;
                }
                owned.flights.push((key.clone(), fresh));
                let group = self.source.group(&key);
                match groups.iter_mut().find(|(seen, _)| *seen == group) {
                    Some((_, members)) => members.push((index, key)),
                    None => groups.push((group, vec![(index, key)])),
                }
            }
            let max_batch = self.core.config.max_batch;
            for (group, members) in &groups {
                if members.len() <= max_batch {
                    let (keys, trip, outcome) = self.fetch_inline_batch(group, members).await;
                    trips += 1;
                    self.finish_inline_batch(members, keys, trip, outcome, &mut results);
                    continue;
                }
                // A group's batches go out `flights_per_group` at a time, as
                // its lane's do on a network. Each completed chunk yields back
                // to this task to record its answers and settle its flights.
                let completed: SegQueue<(usize, InlineChunkDone<S>)> = SegQueue::new();
                let batches: Vec<MaybeBoxFuture<'_, ()>> = members
                    .chunks(max_batch)
                    .enumerate()
                    .map(|(chunk_index, batch)| {
                        let completed = &completed;
                        let work: MaybeBoxFuture<'_, ()> = Box::pin(async move {
                            let done = self.fetch_inline_batch(group, batch).await;
                            completed.push((chunk_index, done));
                        });
                        work
                    })
                    .collect();
                let mut collector = InlineChunkCollector {
                    inner: self,
                    members,
                    max_batch,
                    completed: &completed,
                    results: &mut results,
                };
                trips += self.core.run_inline_batches(batches, &mut collector).await;
            }
            drop(owned);
            for (index, key, flight) in joined {
                flight.settled().await;
                match flight.answer().map(|answer| &answer.result) {
                    // Its fetcher was dropped before the answer came.
                    None | Some(Err(Error::Closed)) => pending.push((index, key)),
                    Some(result) => results[index] = Some(result.clone()),
                }
            }
        }
        self.core.finish_wait(start, trips);
        results
            .into_iter()
            .map(|result| {
                result.unwrap_or(Err(Error::Answers {
                    expected: 1,
                    got: 0,
                }))
            })
            .collect()
    }

    async fn fetch_inline_batch(
        &self,
        group: &S::Group,
        batch: &[(usize, S::Key)],
    ) -> InlineChunkDone<S> {
        let keys: Vec<S::Key> = batch.iter().map(|(_, key)| key.clone()).collect();
        let trip = self.core.next_trip();
        let outcome = {
            let _permit = self.core.in_flight.acquire(1).await;
            self.round_trip(group, &keys).await
        };
        (keys, trip, outcome)
    }

    fn finish_inline_batch(
        &self,
        batch: &[(usize, S::Key)],
        keys: Vec<S::Key>,
        trip: u64,
        outcome: OutcomeOf<S>,
        results: &mut [Option<ResultOf<S>>],
    ) {
        let answers = self.answers(keys.len(), outcome);
        for ((index, _), answer) in batch.iter().zip(&answers) {
            results[*index] = Some(answer.clone());
        }
        self.settle_all(keys, answers, trip);
    }

    fn close_keys(&self, keys: Vec<S::Key>) {
        if keys.is_empty() {
            return;
        }
        let answers = keys.iter().map(|_| Err(Error::Closed)).collect();
        self.settle_all(keys, answers, 0);
    }

    fn settle_all(&self, keys: Vec<S::Key>, answers: Vec<ResultOf<S>>, trip: u64) {
        let now = self.core.runtime.now();
        let mut settled = Vec::with_capacity(keys.len());
        for (key, result) in keys.into_iter().zip(answers) {
            let Some(flight) = self.flights.get(&key) else {
                continue;
            };
            self.cache_answer(&key, &result, now, flight.generation);
            flight.record(Answer { result, trip });
            settled.push((key, flight));
        }
        // Out of the map before anyone wakes: a caller that has its answer
        // and asks again starts a fresh flight, and never joins this settled
        // one for an answer that may not be kept (a decision with no state).
        for (key, flight) in settled {
            self.flights
                .remove_if(&key, |current| Arc::ptr_eq(current, &flight));
            flight.release();
        }
    }

    /// Waits for every slot's answer, together bounded by the deadline.
    ///
    /// A round trip settles its keys in the order the caller queued them, so
    /// the caller suspends on its last unsettled flight first: it is woken
    /// once per round trip, when the whole batch is settled, never once per
    /// key. A worker waiting here holds no thread and runs its other tasks.
    async fn wait(&self, slots: Vec<Slot<S>>, start: u64) -> Vec<ResultOf<S>> {
        {
            let mut events = slots.iter().rev().filter_map(|slot| match slot {
                Slot::Ready(_) => None,
                Slot::Waiting(flight) => Some(flight.event()),
            });
            self.core.wait_events(&mut events, start).await;
        }
        let mut trips = RapidHashSet::default();
        let results = slots
            .into_iter()
            .map(|slot| match slot {
                Slot::Ready(result) => result,
                Slot::Waiting(flight) => match flight.answer() {
                    Some(answer) => {
                        if answer.trip != 0 {
                            trips.insert(answer.trip);
                        }
                        answer.result.clone()
                    }
                    None => {
                        Stats::add(&self.core.stats.deadlines, 1);
                        Err(Error::Deadline(self.core.config.deadline))
                    }
                },
            })
            .collect();
        self.core.finish_wait(start, trips.len() as u64);
        results
    }
}

struct InlineChunkCollector<'a, S>
where
    S: Source,
{
    inner: &'a Inner<S>,
    members: &'a [(usize, S::Key)],
    max_batch: usize,
    completed: &'a SegQueue<(usize, InlineChunkDone<S>)>,
    results: &'a mut [Option<ResultOf<S>>],
}

impl<S> InlineBatchFinished for InlineChunkCollector<'_, S>
where
    S: Source,
{
    fn on_finished(&mut self) {
        while let Some((chunk_index, (keys, trip, outcome))) = self.completed.pop() {
            let start = chunk_index * self.max_batch;
            let end = (start + self.max_batch).min(self.members.len());
            let batch = &self.members[start..end];
            self.inner
                .finish_inline_batch(batch, keys, trip, outcome, self.results);
        }
    }
}

struct BorrowedRoundTrip<'a, S>
where
    S: Source,
{
    source: &'a S,
    group: &'a S::Group,
    keys: &'a [S::Key],
    in_flight: Option<MaybeBoxFuture<'a, Answers<S::Value, S::Error>>>,
    outcome: Option<OutcomeOf<S>>,
}

impl<S> RoundTripAttempt for BorrowedRoundTrip<'_, S>
where
    S: Source,
{
    fn source_name(&self) -> &'static str {
        self.source.name()
    }

    fn key_count(&self) -> usize {
        self.keys.len()
    }

    fn start_attempt(&mut self) {
        self.in_flight = Some(self.source.fetch(self.group, self.keys));
    }

    fn poll_attempt(&mut self, cx: &mut Context<'_>) -> Poll<RoundTripStep> {
        let Some(fetch) = self.in_flight.as_mut() else {
            return Poll::Ready(RoundTripStep::Finished);
        };
        let Poll::Ready(result) = fetch.as_mut().poll(cx) else {
            return Poll::Pending;
        };
        self.in_flight = None;
        let step = match result {
            Ok(answers) if answers.len() == self.keys.len() => {
                self.outcome = Some(Ok(answers));
                RoundTripStep::Finished
            }
            Ok(answers) => {
                self.outcome = Some(Err(Error::Answers {
                    expected: self.keys.len(),
                    got: answers.len(),
                }));
                RoundTripStep::Finished
            }
            Err(error) => {
                self.outcome = Some(Err(Error::Source(error)));
                RoundTripStep::Error
            }
        };
        Poll::Ready(step)
    }

    fn clear_attempt(&mut self) {
        self.in_flight = None;
    }

    fn is_retryable(&self) -> bool {
        matches!(
            &self.outcome,
            Some(Err(Error::Source(error))) if self.source.retryable(error)
        )
    }

    fn on_deadline(&mut self, deadline: Duration) {
        self.outcome = Some(Err(Error::Deadline(deadline)));
    }

    fn on_panic(&mut self) {
        self.outcome = Some(Err(Error::Panicked));
    }

    fn format_retry_error(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(Err(Error::Source(error))) = &self.outcome {
            fmt::Display::fmt(error, f)
        } else {
            Ok(())
        }
    }
}

struct LaneDriveState<S>
where
    S: Source,
{
    inner: Arc<Inner<S>>,
    group: S::Group,
    lane: LaneOf<S>,
    batch: Vec<S::Key>,
    outcome: Option<OutcomeOf<S>>,
}

impl<S> DriveState for LaneDriveState<S>
where
    S: Source,
{
    fn take_batch(&mut self, max_batch: usize) -> bool {
        self.batch = self.lane.take(max_batch);
        !self.batch.is_empty()
    }

    fn release_lane(&mut self) {
        self.lane.release();
    }

    fn reclaim_if_waiting(&mut self, flights_per_group: usize) -> bool {
        self.lane.has_waiting() && self.lane.claim(flights_per_group)
    }

    fn remove_lane_if_idle(&mut self) {
        if self.lane.is_idle() {
            let lane = &self.lane;
            self.inner.lanes.remove_if(&self.group, |current| {
                Arc::ptr_eq(current, lane) && lane.is_idle()
            });
        }
    }

    fn run_round_trip<'a>(&'a mut self, core: &'a ServiceCore) -> MaybeBoxFuture<'a, ()> {
        Box::pin(async move {
            let mut driver = BorrowedRoundTrip {
                source: &self.inner.source,
                group: &self.group,
                keys: &self.batch,
                in_flight: None,
                outcome: None,
            };
            core.run_round_trip(&mut driver).await;
            self.outcome = driver.outcome;
        })
    }

    fn deliver(&mut self, trip: u64) {
        let batch = std::mem::take(&mut self.batch);
        let outcome = self.outcome.take().unwrap_or(Err(Error::Closed));
        self.inner.deliver(batch, outcome, trip);
    }

    fn cancel(&mut self) {
        let mut closed = std::mem::take(&mut self.batch);
        if self.lane.cancel() {
            self.inner
                .lanes
                .remove_if(&self.group, |current| Arc::ptr_eq(current, &self.lane));
            closed.extend(self.lane.take(usize::MAX));
        }
        self.inner.close_keys(closed);
    }
}

/// The flights an inline call registered and has not settled yet: dropped
/// before their answers came (the call cancelled), it settles them as closed,
/// so whoever joined them fetches the keys instead of waiting for ever.
struct Owned<'a, S>
where
    S: Source,
{
    inner: &'a Inner<S>,
    flights: Vec<(S::Key, FlightOf<S>)>,
}

impl<S> Drop for Owned<'_, S>
where
    S: Source,
{
    fn drop(&mut self) {
        for (key, flight) in self.flights.drain(..) {
            if flight.answer().is_some() {
                continue;
            }
            flight.settle(Answer {
                result: Err(Error::Closed),
                trip: 0,
            });
            self.inner
                .flights
                .remove_if(&key, |current| Arc::ptr_eq(current, &flight));
        }
    }
}

pub trait InvalidateCallback<S>: Fn(&S::Key) -> bool
where
    S: Source,
{
}

impl<CallbackImplementation, S> InvalidateCallback<S> for CallbackImplementation
where
    S: Source,
    CallbackImplementation: Fn(&S::Key) -> bool + ?Sized,
{
}

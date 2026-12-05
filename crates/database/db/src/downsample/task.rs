//! The downsample job: keeps every downsample collection current, from each
//! update event and on a short timer for what events cannot say. It runs in
//! the background on the database's worker pool (`workers::spawn_background`).
//!
//! A database with no downsample collection runs no timer at all: the job
//! waits for the collection set to change, so an idle node's downsample work
//! costs nothing until a collection asks for it.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use events::EventName;
use storage::corekv::Store;

/// How often every downsample collection is refreshed whatever the events
/// say.
const REFRESH_EVERY: Duration = Duration::from_millis(250);

/// What woke the job.
enum Wake<M> {
    Tick,
    Event(Option<M>),
}

/// Whichever of `tick` and `event` completes first; `tick` wins a tie.
async fn first<M, T, E>(tick: T, event: E) -> Wake<M>
where
    T: Future<Output = ()>,
    E: Future<Output = Option<M>>,
{
    let (mut tick, mut event) = (pin!(tick), pin!(event));
    std::future::poll_fn(|cx| {
        if tick.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Wake::Tick);
        }
        event.as_mut().poll(cx).map(Wake::Event)
    })
    .await
}

impl<S> crate::database::DB<S>
where
    S: Store + 'static,
{
    /// Starts the downsample job on the database's pool. It runs until it is
    /// aborted or its worker stops.
    pub fn start_downsample_task(self: Arc<Self>) -> crate::Background {
        let pool = self.pool().cloned();
        workers::spawn_background(pool.as_ref(), "db::downsample", move || async move {
            self.run_downsamples().await
        })
        .into()
    }

    /// Whether any cached collection declares a downsample interval: one
    /// cache read, made once per publication of the collection map.
    fn has_downsample_collections(&self) -> bool {
        self.collections.peek(|cache| {
            cache
                .values()
                .any(|c| c.schema().downsample_interval.is_some())
        })
    }

    /// The job's body, on its worker: rest until a collection downsamples,
    /// then keep the collections current until none does.
    async fn run_downsamples(self: &Arc<Self>) {
        // The node's own background work runs for no request.
        let context = defra_core::RequestContext::default();
        if let Err(error) = self.bootstrap_downsamples_as(&context, None).await {
            tracing::warn!(error = %error, "Failed to bootstrap downsample collections");
        }
        loop {
            // Armed before the check, so a collection published meanwhile is
            // not missed.
            let changed = self.collections.changed();
            if self.has_downsample_collections() {
                drop(changed);
                self.run_downsamples_live(&context).await;
                continue;
            }
            changed.await;
        }
    }

    /// The tick and update loop while at least one collection downsamples.
    /// Returns once none does, so the caller rests.
    async fn run_downsamples_live(self: &Arc<Self>, context: &defra_core::RequestContext) {
        let mut subscription = self
            .event_bus()
            .map(|bus| bus.subscribe(&[EventName::Update]));
        // The epoch of the last map found to hold a downsample collection.
        let mut looked = None;
        loop {
            // Looked at again whenever the map was published since, not only
            // when the tick fires: updates that come faster than the tick
            // start a fresh one on every pass.
            let epoch = self.collections.epoch();
            if looked != Some(epoch) {
                if !self.has_downsample_collections() {
                    return;
                }
                looked = Some(epoch);
            }
            let tick = match workers::sleep(REFRESH_EVERY) {
                Ok(tick) => tick,
                Err(error) => {
                    tracing::error!(%error, "the downsample job stopped: it runs only on a worker");
                    return;
                }
            };
            let wake = match subscription.as_mut() {
                Some(events) => first(tick, events.recv()).await,
                None => {
                    tick.await;
                    Wake::Tick
                }
            };
            let message = match wake {
                Wake::Tick => {
                    if let Err(error) = self.bootstrap_downsamples_as(context, None).await {
                        tracing::warn!(error = %error, "Failed to refresh downsample collections");
                    }
                    continue;
                }
                // The bus closed: the timer alone keeps the collections
                // current.
                Wake::Event(None) => {
                    subscription = None;
                    continue;
                }
                Wake::Event(Some(message)) => message,
            };
            if subscription
                .as_ref()
                .is_some_and(|events| events.check_and_reset_dropped() > 0)
            {
                tracing::warn!(
                    "Downsample event subscription dropped messages; rebuilding all downsample collections"
                );
                if let Err(error) = self.bootstrap_downsamples_as(context, None).await {
                    tracing::warn!(
                        error = %error,
                        "Failed to rebuild downsample collections after dropped events"
                    );
                }
            }
            let Some(update) = message.as_update() else {
                continue;
            };
            if let Err(error) = self
                .process_downsample_update(&update.collection_id, &update.doc_id)
                .await
            {
                tracing::warn!(
                    collection_id = %update.collection_id,
                    doc_id = %update.doc_id,
                    error = %error,
                    "Failed to process downsample update"
                );
            }
        }
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use events::{Bus, ChannelBus, Message, Update};
    use schema::CollectionVersion;
    use storage::RegolithStore;

    use crate::collection::{Cached, Collection};

    const WITHIN: Duration = Duration::from_secs(5);

    /// Once no collection downsamples, the job goes back to rest and drops
    /// its subscription, even while updates arrive faster than its refresh
    /// tick: each update starts a fresh tick, so a check made only when the
    /// tick fires never runs.
    #[test]
    fn the_job_rests_once_no_collection_downsamples_under_steady_updates() {
        workers::block_on(async {
            let bus = Arc::new(ChannelBus::new());
            let mut db = crate::DB::new(RegolithStore::in_memory().unwrap()).unwrap();
            db.set_event_bus(Arc::clone(&bus) as Arc<dyn Bus>);
            let db = Arc::new(db);
            let resting = bus.subscriber_count();

            let mut rollup = CollectionVersion::new("Rollup", "v1", "rollup", Vec::new());
            rollup.downsample_interval = Some("1s".into());
            let rollup = Collection::new(rollup, crdt::Crdts::default());
            db.collections.rcu(|map| {
                let mut map = map.clone();
                assert_eq!(map.offer(rollup.clone()), Cached::Taken);
                map
            });
            let job = Arc::clone(&db).start_downsample_task();
            let started = Instant::now();
            while bus.subscriber_count() == resting {
                assert!(started.elapsed() < WITHIN, "the job never went live");
                workers::delay(Duration::from_millis(5))
                    .unwrap()
                    .await
                    .unwrap();
            }

            db.collections.rcu(|map| {
                let mut map = map.clone();
                map.remove("Rollup");
                map
            });
            let started = Instant::now();
            // A publication drops the subscription the job let go of.
            while bus.subscriber_count() != resting {
                assert!(
                    started.elapsed() < WITHIN,
                    "the job stayed live with no downsample collection"
                );
                bus.publish(Message::update(Update::new(
                    "doc".into(),
                    cid::Cid::default(),
                    "elsewhere".into(),
                    Vec::new(),
                    false,
                    false,
                )));
                workers::delay(Duration::from_millis(20))
                    .unwrap()
                    .await
                    .unwrap();
            }
            job.abort();
        })
        .unwrap()
    }
}

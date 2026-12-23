//! Subscription delivery over an in-memory socket: the core's frames forwarded
//! into a channel and read off its other end, with no HTTP and no SSE.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cid::Cid;
use defra_core::thread_bounds::MaybeBoxFuture;
use events::{Bus, ChannelBus, ChannelBusConfig, EventName, Message, Update};
use futures::channel::{mpsc, oneshot};
use futures::future::{pending, ready};
use futures::{FutureExt, Stream, StreamExt};
use query::executor::{QueryRequest, QueryResponse, QueryResponseError};
use query::QueryError;
use serde_json::json;

use super::{graphql, DeliveryFrame, DeliveryQuery, EventVisibility, SubscriptionRequest};

const SUBSCRIPTION: &str = "subscription { User { name } }";

/// What each query of the delivery answers: the open check, and the run
/// scoped to each document.
struct Answers {
    open: QueryResponse,
    documents: Vec<(&'static str, QueryResponse)>,
}

impl DeliveryQuery for Answers {
    fn run(&self, request: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse> {
        let response = self
            .documents
            .iter()
            .find(|(doc_id, _)| request.query.contains(doc_id))
            .map_or_else(|| self.open.clone(), |(_, response)| response.clone());
        Box::pin(ready(response))
    }
}

/// The subscriber may observe only `bae-a`.
struct OnlyA;

impl EventVisibility for OnlyA {
    fn can_observe<'call>(
        &'call self,
        _: &'call str,
        doc_id: &'call str,
    ) -> MaybeBoxFuture<'call, bool> {
        Box::pin(ready(doc_id == "bae-a"))
    }
}

/// Opens, then never answers a query scoped to a document; `asked` is set
/// once one is pending.
struct StalledQuery {
    asked: Arc<AtomicBool>,
}

impl DeliveryQuery for StalledQuery {
    fn run(&self, request: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse> {
        if request.query == SUBSCRIPTION {
            return Box::pin(ready(opened()));
        }
        self.asked.store(true, Ordering::SeqCst);
        Box::pin(pending())
    }
}

/// Never answers whether the subscriber may observe a document; `asked` is
/// set once a check is pending.
struct StalledVisibility {
    asked: Arc<AtomicBool>,
}

impl EventVisibility for StalledVisibility {
    fn can_observe<'call>(
        &'call self,
        _: &'call str,
        _: &'call str,
    ) -> MaybeBoxFuture<'call, bool> {
        self.asked.store(true, Ordering::SeqCst);
        Box::pin(pending())
    }
}

/// Read `frames` up to a callback `asked` reports pending, close, and return
/// every frame the stream sends without waiting on that callback.
fn close_while_asked<S, T>(
    frames: S,
    asked: &AtomicBool,
    close: oneshot::Sender<()>,
) -> Vec<&'static str>
where
    S: Stream<Item = DeliveryFrame<T>>,
{
    let mut frames = std::pin::pin!(frames);
    let mut kinds = vec![kind(
        &futures_lite::future::block_on(frames.next()).unwrap(),
    )];
    assert!(
        frames.next().now_or_never().is_none(),
        "the stream waits on its callback"
    );
    assert!(asked.load(Ordering::SeqCst), "the callback is pending");
    close.send(()).unwrap();
    while let Some(frame) = frames
        .next()
        .now_or_never()
        .expect("closing ends the wait at once")
    {
        kinds.push(kind(&frame));
    }
    kinds
}

fn opened() -> QueryResponse {
    QueryResponse::success(json!({}))
}

fn users(names: &[&str]) -> QueryResponse {
    QueryResponse::success(
        json!({"User": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()}),
    )
}

fn failed(error: QueryError) -> QueryResponse {
    QueryResponse {
        data: None,
        errors: vec![QueryResponseError::from_query_error(error)],
        extensions: None,
    }
}

fn update(doc_id: &str) -> Message {
    update_in(doc_id, "collection")
}

/// A local write of `doc_id` in the collection whose stable ID is `collection_id`.
fn update_in(doc_id: &str, collection_id: &str) -> Message {
    Message::update(Update::new(
        doc_id.to_owned(),
        Cid::default(),
        collection_id.to_owned(),
        Vec::<u8>::new(),
        false,
        false,
    ))
}

/// A merge of `doc_id`: the collection version ID in `collection_id`, the
/// stable ID only in the observation field.
fn merged(doc_id: &str, version_id: &str, stable_id: &str) -> Message {
    Message::update(
        Update::new(
            doc_id.to_owned(),
            Cid::default(),
            version_id.to_owned(),
            Vec::<u8>::new(),
            false,
            true,
        )
        .with_observation_collection_id(stable_id.to_owned()),
    )
}

fn request() -> SubscriptionRequest {
    SubscriptionRequest {
        query: SUBSCRIPTION.to_owned(),
        operation_name: None,
        variables: None,
        identity: None,
        context: Default::default(),
        limits: Default::default(),
        collection_id: None,
    }
}

fn kind<T>(frame: &DeliveryFrame<T>) -> &'static str {
    match frame {
        DeliveryFrame::Ready => "ready",
        DeliveryFrame::Data(_) => "data",
        DeliveryFrame::Error(_) => "error",
        DeliveryFrame::ResyncRequired => "resync-required",
        DeliveryFrame::Complete => "complete",
    }
}

/// What reads the other end of a test socket.
trait SocketPeer<T, F>: FnOnce(mpsc::UnboundedReceiver<DeliveryFrame<T>>) -> F {}

impl<P, T, F> SocketPeer<T, F> for P where P: FnOnce(mpsc::UnboundedReceiver<DeliveryFrame<T>>) -> F {}

/// Carry `frames` over an in-memory socket while `peer` reads the socket's
/// other end; returns what `peer` returns.
fn over_socket<S, T, P, F, R>(frames: S, peer: P) -> R
where
    S: Stream<Item = DeliveryFrame<T>>,
    P: SocketPeer<T, F>,
    F: std::future::Future<Output = R>,
{
    let (socket, other_end) = mpsc::unbounded();
    let carry = frames.map(Ok).forward(socket);
    futures_lite::future::block_on(async {
        let (carried, read) = futures::join!(carry, peer(other_end));
        carried.unwrap();
        read
    })
}

/// Every frame left on the socket, by kind.
async fn rest<T>(mut socket: mpsc::UnboundedReceiver<DeliveryFrame<T>>) -> Vec<&'static str> {
    let mut kinds = Vec::new();
    while let Some(frame) = socket.next().await {
        kinds.push(kind(&frame));
    }
    kinds
}

/// The frames up to and including the first data frame, by kind, and that
/// frame's item; no item when the stream ended first.
async fn until_data<T>(
    socket: &mut mpsc::UnboundedReceiver<DeliveryFrame<T>>,
) -> (Vec<&'static str>, Option<T>) {
    let mut kinds = Vec::new();
    while let Some(frame) = socket.next().await {
        kinds.push(kind(&frame));
        if let DeliveryFrame::Data(item) = frame {
            return (kinds, Some(item));
        }
    }
    (kinds, None)
}

#[test]
fn a_subscription_is_ready_before_its_data_and_completes_last() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    let (close, closed) = oneshot::channel::<()>();
    let answers = Answers {
        open: opened(),
        documents: vec![("bae-empty", users(&[])), ("bae-a", users(&["Ann"]))],
    };
    let frames = graphql(
        subscription,
        request(),
        async {
            let _ = closed.await;
        },
        answers,
    );
    bus.publish(update("bae-empty"));
    bus.publish(update("bae-a"));
    let kinds = over_socket(frames, |mut socket| async move {
        let (mut kinds, response) = until_data(&mut socket).await;
        let response = response.expect("an update with rows is delivered as data");
        assert_eq!(response.data, Some(json!({"User": [{"name": "Ann"}]})));
        close.send(()).unwrap();
        kinds.extend(rest(socket).await);
        kinds
    });
    assert_eq!(kinds, ["ready", "data", "complete"]);
}

#[test]
fn a_subscription_refused_at_open_sends_its_error_then_completes_without_ready() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    let answers = Answers {
        open: failed(QueryError::unknown_field(
            "In field \"nope\": Unknown field.",
        )),
        documents: Vec::new(),
    };
    let frames = graphql(subscription, request(), pending(), answers);
    assert_eq!(over_socket(frames, rest), ["error", "complete"]);
}

#[test]
fn a_failed_result_is_the_last_before_complete() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    let answers = Answers {
        open: opened(),
        documents: vec![(
            "bae-a",
            failed(QueryError::internal("the store read failed")),
        )],
    };
    let frames = graphql(subscription, request(), pending(), answers);
    bus.publish(update("bae-a"));
    bus.publish(update("bae-a"));
    assert_eq!(over_socket(frames, rest), ["ready", "error", "complete"]);
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.loss")]
fn a_lost_update_requires_a_resync_then_completes() {
    let bus = ChannelBus::with_config(ChannelBusConfig::new().with_event_buffer_size(1));
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    bus.publish(update("bae-a"));
    bus.publish(update("bae-b"));
    let answers = Answers {
        open: opened(),
        documents: vec![("bae-a", users(&["Ann"]))],
    };
    let frames = graphql(subscription, request(), pending(), answers);
    assert_eq!(
        over_socket(frames, rest),
        ["ready", "resync-required", "complete"]
    );
}

/// A loss recorded while the reader had already drained the queue, just
/// before the publisher closed it, is still a loss: the queue's end is
/// checked like every message is, so the subscriber is told to resync rather
/// than left with stale state.
#[test]
#[mantra_macros::req_test("defra.events.subscription.loss")]
fn a_loss_recorded_before_the_queue_ended_is_a_resync_not_a_plain_end() {
    let bus = ChannelBus::with_config(ChannelBusConfig::new().with_event_buffer_size(1));
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    // The publisher fills the queue, then finds it full: the drop is recorded
    // and the publisher closes the queue. Draining what it held leaves an end
    // with the loss behind it, which only the check on the end can report.
    bus.publish(update("bae-a"));
    bus.publish(update("bae-b"));
    assert_eq!(subscription.dropped_count(), 1, "one update was lost");
    assert!(subscription.try_take().is_ok(), "the queue held one update");
    assert!(
        matches!(
            subscription.try_take(),
            Err(events::TryRecvError::Disconnected)
        ),
        "the queue ended with nothing left"
    );
    assert_eq!(subscription.dropped_count(), 1, "the loss is still owed");
    let answers = Answers {
        open: opened(),
        documents: vec![("bae-a", users(&["Ann"]))],
    };
    let frames = graphql(subscription, request(), pending(), answers);
    assert_eq!(
        over_socket(frames, rest),
        ["ready", "resync-required", "complete"]
    );
}

/// An ordinary end is still only a complete: no loss was recorded.
#[test]
#[mantra_macros::req_test("defra.events.subscription.loss")]
fn a_queue_that_ends_without_a_loss_completes_without_a_resync() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    let answers = Answers {
        open: opened(),
        documents: Vec::new(),
    };
    let frames = graphql(subscription, request(), pending(), answers);
    bus.close();
    assert_eq!(over_socket(frames, rest), ["ready", "complete"]);
}

#[test]
fn closing_during_the_open_check_completes_at_once() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    let answers = Answers {
        open: opened(),
        documents: Vec::new(),
    };
    let frames = graphql(subscription, request(), ready(()), answers);
    assert_eq!(over_socket(frames, rest), ["complete"]);
}

#[test]
fn closing_while_a_scoped_query_is_pending_completes_at_once() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    let (close, closed) = oneshot::channel::<()>();
    let asked = Arc::new(AtomicBool::new(false));
    let queries = StalledQuery {
        asked: asked.clone(),
    };
    let frames = graphql(
        subscription,
        request(),
        async {
            let _ = closed.await;
        },
        queries,
    );
    bus.publish(update("bae-a"));
    assert_eq!(
        close_while_asked(frames, &asked, close),
        ["ready", "complete"]
    );
}

#[test]
fn closing_while_a_visibility_check_is_pending_completes_at_once() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe(&[EventName::Update]);
    let (close, closed) = oneshot::channel::<()>();
    let asked = Arc::new(AtomicBool::new(false));
    let visibility = StalledVisibility {
        asked: asked.clone(),
    };
    let frames = super::events(
        subscription,
        async {
            let _ = closed.await;
        },
        visibility,
    );
    bus.publish(update("bae-a"));
    assert_eq!(
        close_while_asked(frames, &asked, close),
        ["ready", "complete"]
    );
}

#[test]
fn the_event_bus_delivers_only_what_the_subscriber_may_observe() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe(&[EventName::Update]);
    let (close, closed) = oneshot::channel::<()>();
    let frames = super::events(
        subscription,
        async {
            let _ = closed.await;
        },
        OnlyA,
    );
    bus.publish(update("bae-hidden"));
    bus.publish(update("bae-a"));
    let kinds = over_socket(frames, |mut socket| async move {
        let (mut kinds, event) = until_data(&mut socket).await;
        let event = event.expect("a visible update is delivered as data");
        assert_eq!(event["name"], "update");
        assert_eq!(event["data"]["doc_id"], "bae-a");
        close.send(()).unwrap();
        kinds.extend(rest(socket).await);
        kinds
    });
    assert_eq!(kinds, ["ready", "data", "complete"]);
}

/// The data of every data frame left on the socket.
async fn data<T>(mut socket: mpsc::UnboundedReceiver<DeliveryFrame<T>>) -> Vec<T> {
    let mut items = Vec::new();
    while let Some(frame) = socket.next().await {
        if let DeliveryFrame::Data(item) = frame {
            items.push(item);
        }
    }
    items
}

/// A subscription filtered to its collection runs no query for another
/// collection's update, even one whose query would return rows, and still
/// runs it for a merge of its own collection, which carries a version ID in
/// `collection_id`, and for a local write.
#[test]
#[mantra_macros::req_test("defra.events.collection.skip-other")]
fn another_collections_update_runs_no_query_and_a_merge_of_its_own_does() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    // Every document's query answers with a row, so a query the filter let
    // through would be a data frame.
    let answers = Answers {
        open: opened(),
        documents: vec![
            ("bae-other", users(&["Other"])),
            ("bae-merged", users(&["Merged"])),
            ("bae-local", users(&["Local"])),
        ],
    };
    let frames = graphql(
        subscription,
        SubscriptionRequest {
            collection_id: Some("user-stable".to_owned()),
            ..request()
        },
        pending(),
        answers,
    );
    bus.publish(update_in("bae-other", "device-stable"));
    bus.publish(merged("bae-merged", "user-version", "user-stable"));
    bus.publish(update_in("bae-local", "user-stable"));
    bus.close();
    let delivered: Vec<_> = over_socket(frames, data)
        .into_iter()
        .map(|response| response.data)
        .collect();
    assert_eq!(
        delivered,
        [
            Some(json!({"User": [{"name": "Merged"}]})),
            Some(json!({"User": [{"name": "Local"}]})),
        ]
    );
}

/// No collection ID, for a shape that names none or a view, keeps every
/// update.
#[test]
#[mantra_macros::req_test("defra.events.collection.unfiltered")]
fn a_subscription_without_a_collection_keeps_every_update() {
    let bus = ChannelBus::new();
    let subscription = bus.subscribe_closing_on_overflow(&[EventName::Update]);
    let answers = Answers {
        open: opened(),
        documents: vec![("bae-other", users(&["Other"]))],
    };
    let frames = graphql(subscription, request(), pending(), answers);
    bus.publish(update_in("bae-other", "device-stable"));
    bus.close();
    assert_eq!(over_socket(frames, data).len(), 1);
}

/// One collection: an old version without a policy, and the active one.
struct Lineage {
    active: Option<schema::CollectionVersion>,
}

fn version(id: &str, policy: bool) -> schema::CollectionVersion {
    let mut version = schema::CollectionVersion::new("User", id, "users", Vec::new());
    version.policy = policy.then(|| schema::PolicyDescription {
        id: "policy".into(),
        resource_name: "users".into(),
    });
    version
}

#[async_trait::async_trait]
impl super::DeliveryCollections for Lineage {
    async fn find_collection_by_name(
        &self,
        _: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>> {
        Ok(self.active.clone())
    }

    async fn find_collection_by_id(
        &self,
        collection_id: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>> {
        Ok(self.active.clone().filter(|_| collection_id == "users"))
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>> {
        Ok(Some(version(version_id, false)))
    }
}

/// An event that names an old version without a policy is still decided by the
/// policy of the collection's active version.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing.pinned_read")]
fn an_event_of_an_old_version_is_decided_by_the_active_policy() {
    let seen = |active, answer: QueryResponse| {
        let visibility = super::DocumentVisibility::new(
            Answers {
                open: answer,
                documents: Vec::new(),
            },
            Some(Lineage { active }),
            None,
            Default::default(),
            true,
        );
        futures_lite::future::block_on(visibility.can_observe("old", "bae-a"))
    };
    let nothing = || QueryResponse::success(json!({ "User": [] }));
    let document = || QueryResponse::success(json!({ "User": [{ "_docID": "bae-a" }] }));
    assert!(!seen(Some(version("new", true)), nothing()));
    assert!(seen(Some(version("new", true)), document()));
    assert!(seen(Some(version("new", false)), nothing()), "no policy");
    assert!(!seen(None, nothing()), "no active version");
}

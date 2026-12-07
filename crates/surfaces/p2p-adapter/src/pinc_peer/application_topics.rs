//! Application-owned publish/subscribe topics on pinc's raw topic layer.
//!
//! Each subscription names who may publish to it ([`TopicPublishers`]), and
//! the receiving node checks the publisher pinc verified against that list
//! before a message reaches the subscription. pinc itself drops a message
//! whose origin this node revoked, so no revocation check is repeated here.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use defra_pinc::PincTransport;
use p2p::rt::mpsc;
use p2p::transport::PeerId;
use p2p::{P2PTransport, TransportEvent};
use rapidhash::{RapidHashMap, RapidHashSet};
use regolith::sync::{Atom, Event};
use tracing::debug;

use crate::P2PError;

/// The prefix that keeps application topics out of DefraDB's own topic space.
pub const APPLICATION_TOPIC_PREFIX: &str = "/defra-app/";

/// The longest wire topic pinc carries, in bytes.
const MAX_WIRE_TOPIC: usize = 255;

/// The longest application topic name, in bytes: the wire topic less the
/// prefix.
pub const MAX_APPLICATION_TOPIC_NAME: usize = MAX_WIRE_TOPIC - APPLICATION_TOPIC_PREFIX.len();

/// How many undelivered messages one subscription holds.
pub const SUBSCRIPTION_CAPACITY: usize = 64;

/// Who may publish to an application topic, as a subscription names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopicPublishers {
    /// Any peer this node admits. An open topic is a visible choice: no
    /// subscription gets it by default.
    AnyAdmittedPeer,
    /// Only these pinc peer ids. An empty list admits nobody but this node.
    Only(Vec<String>),
}

/// A subscription's resolved allow-list: `None` for any admitted peer.
type Allowed = Option<RapidHashSet<PeerId>>;

impl TopicPublishers {
    fn resolve(&self) -> Result<Allowed, P2PError> {
        match self {
            Self::AnyAdmittedPeer => Ok(None),
            Self::Only(peers) => peers
                .iter()
                .map(|peer| {
                    defra_pinc::parse_canonical_peer_id(peer).map_err(|error| {
                        P2PError::InvalidInput(format!(
                            "application topic publisher {peer:?} is not a pinc peer id: {error}"
                        ))
                    })
                })
                .collect::<Result<RapidHashSet<_>, _>>()
                .map(Some),
        }
    }
}

/// One application topic message, attributed to the pinc identity that
/// signed and published it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationTopicMessage {
    pub topic: String,
    pub publisher: String,
    pub payload: Vec<u8>,
}

/// What a subscription lost, counted as it happens.
#[derive(Debug, Default)]
struct Losses {
    /// Messages dropped because the subscription was full.
    full: AtomicU64,
    /// Messages dropped because their publisher is not on the subscription's
    /// allow-list.
    refused: AtomicU64,
}

/// A bounded stream of messages on one application topic. Dropping it ends
/// the subscription.
pub struct ApplicationTopicSubscription {
    topic: String,
    messages: mpsc::Receiver<ApplicationTopicMessage>,
    losses: Arc<Losses>,
    /// Set once the node shut down. The registry's old snapshot, which holds
    /// this subscription's sender, is reclaimed later, so the channel alone
    /// would not end.
    closed: Arc<Event>,
    /// Set once `recv` returned `None`. A delivery that read the registry
    /// before the shutdown can still queue a message after that; the
    /// subscription has ended and never hands it over.
    ended: bool,
    /// Held only to be dropped with the subscription.
    _registration: Registration,
}

impl ApplicationTopicSubscription {
    /// The application topic name, without the `/defra-app/` wire prefix.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// The next message, or `None` once the node has shut down and every
    /// message delivered before has been taken. `None` is final: a message
    /// that a delivery under way at the shutdown queues afterwards is dropped.
    pub async fn recv(&mut self) -> Option<ApplicationTopicMessage> {
        if self.ended {
            return None;
        }
        if let Some(message) = self.try_recv() {
            return Some(message);
        }
        if self.ended || self.closed.is_set() {
            self.end();
            return None;
        }
        let closed = Arc::clone(&self.closed);
        let received = {
            let next = std::pin::pin!(self.messages.recv());
            let shutdown = std::pin::pin!(closed.wait());
            match futures::future::select(next, shutdown).await {
                futures::future::Either::Left((message, _)) => Some(message),
                futures::future::Either::Right(_) => None,
            }
        };
        let next = match received {
            Some(message) => message,
            None => {
                self.messages.close();
                self.try_recv()
            }
        };
        if next.is_none() {
            self.end();
        }
        next
    }

    /// The next message already delivered, without waiting; nothing once
    /// `recv` has returned `None`.
    pub fn try_recv(&mut self) -> Option<ApplicationTopicMessage> {
        if self.ended {
            return None;
        }
        match self.messages.try_recv() {
            Ok(message) => Some(message),
            Err(mpsc::error::TryRecvError::Disconnected) => {
                self.end();
                None
            }
            Err(mpsc::error::TryRecvError::Empty) if self.closed.is_set() => {
                self.end();
                None
            }
            Err(mpsc::error::TryRecvError::Empty) => None,
        }
    }

    fn end(&mut self) {
        self.ended = true;
        self.messages.close();
    }

    /// How many messages this subscription dropped because it was full.
    pub fn dropped_full(&self) -> u64 {
        self.losses.full.load(Ordering::Relaxed)
    }

    /// How many messages this subscription dropped because their publisher
    /// is not on its allow-list.
    pub fn refused_publishers(&self) -> u64 {
        self.losses.refused.load(Ordering::Relaxed)
    }
}

struct Subscriber {
    id: u64,
    messages: mpsc::Sender<ApplicationTopicMessage>,
    allowed: Allowed,
    losses: Arc<Losses>,
}

/// Every subscription by wire topic, swapped as a whole: delivery reads one
/// snapshot and never takes a subscriber out of it.
type Subscribers = RapidHashMap<String, Vec<Arc<Subscriber>>>;

type Registry = Arc<Atom<Subscribers>>;

/// One subscriber's place in the registry, removed when this is dropped: with
/// its subscription, or with a `subscribe` that failed or was cancelled.
struct Registration {
    registry: Registry,
    wire_topic: String,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        remove_subscribers(&self.registry, &self.wire_topic, &[self.id]);
    }
}

/// Drop every subscriber, and with them every sender.
fn clear(registry: &Registry) {
    registry.rcu(|_| Subscribers::default());
}

/// Shut the registry down: raise `closed`, which ends every `recv`, and drop
/// every subscriber. Emptying the registry alone does not end a `recv`: an
/// earlier snapshot of it can still hold the subscription's sender.
fn close(registry: &Registry, closed: &Event) {
    closed.set();
    clear(registry);
}

fn remove_subscribers(registry: &Registry, wire_topic: &str, ids: &[u64]) {
    registry.rcu(|subscribers| {
        let mut next = subscribers.clone();
        if let Some(list) = next.get_mut(wire_topic) {
            list.retain(|subscriber| !ids.contains(&subscriber.id));
            if list.is_empty() {
                next.remove(wire_topic);
            }
        }
        next
    });
}

/// The pinc peer's application topic registry. It reuses the peer's raw topic
/// commands and dispatches only wire topics under [`APPLICATION_TOPIC_PREFIX`].
#[derive(Clone)]
pub struct ApplicationTopics {
    transport: PincTransport,
    subscribers: Registry,
    next_id: Arc<AtomicU64>,
    closed: Arc<Event>,
}

impl ApplicationTopics {
    pub(super) fn new(transport: PincTransport) -> Self {
        Self {
            transport,
            subscribers: Arc::new(Atom::new(Subscribers::default())),
            next_id: Arc::new(AtomicU64::new(0)),
            closed: Arc::new(Event::new()),
        }
    }

    /// Drop every subscriber and refuse new subscriptions, as the node shuts
    /// down: each subscription's `recv` then returns what it already holds
    /// and ends with `None`.
    pub fn close(&self) {
        close(&self.subscribers, &self.closed);
    }

    fn refuse_closed(&self) -> Result<(), P2PError> {
        if self.closed.is_set() {
            return Err(P2PError::Transport(
                "application topics are closed: the node shut down".to_owned(),
            ));
        }
        Ok(())
    }

    /// The largest payload [`Self::publish`] accepts: one pinc topic message.
    pub fn max_payload(&self) -> usize {
        self.transport.max_raw_publish().unwrap_or(0)
    }

    /// Subscribe to the application topic `topic`, accepting messages only
    /// from `publishers`. The wire name is `"/defra-app/<topic>"`.
    pub async fn subscribe(
        &self,
        topic: &str,
        publishers: TopicPublishers,
    ) -> Result<ApplicationTopicSubscription, P2PError> {
        let wire_topic = wire_topic(topic)?;
        let allowed = publishers.resolve()?;
        let (messages, receiver) = mpsc::channel(SUBSCRIPTION_CAPACITY);
        let losses = Arc::new(Losses::default());
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let subscriber = Arc::new(Subscriber {
            id,
            messages,
            allowed,
            losses: Arc::clone(&losses),
        });
        self.subscribers.rcu(|subscribers| {
            let mut next = subscribers.clone();
            next.entry(wire_topic.clone())
                .or_default()
                .push(Arc::clone(&subscriber));
            next
        });
        let registration = Registration {
            registry: Arc::clone(&self.subscribers),
            wire_topic: wire_topic.clone(),
            id,
        };
        // A close that ran before the subscriber went in has already emptied
        // the registry; this one would keep its sender open.
        self.refuse_closed()?;
        self.transport
            .subscribe_raw(wire_topic)
            .await
            .map_err(|error| P2PError::Transport(error.to_string()))?;
        Ok(ApplicationTopicSubscription {
            topic: topic.to_owned(),
            messages: receiver,
            losses,
            closed: Arc::clone(&self.closed),
            ended: false,
            _registration: registration,
        })
    }

    /// Publish `payload` on the application topic `topic`.
    pub async fn publish(&self, topic: &str, payload: Vec<u8>) -> Result<String, P2PError> {
        let wire_topic = wire_topic(topic)?;
        let limit = self.max_payload();
        if payload.len() > limit {
            return Err(P2PError::InvalidInput(format!(
                "application topic payload is {} bytes, over the {limit} byte limit",
                payload.len(),
            )));
        }
        self.transport
            .publish_raw(wire_topic, payload)
            .await
            .map(|id| id.to_string())
            .map_err(|error| P2PError::Transport(error.to_string()))
    }

    /// Take an application message out of the transport event stream and
    /// hand it to the subscriptions whose allow-list names its publisher.
    pub(crate) fn route<T>(&self, event: TransportEvent<T>) -> Option<TransportEvent<T>> {
        match event {
            TransportEvent::GossipRawMessage {
                source,
                topic,
                data,
                ..
            } if is_wire_topic(&topic) => {
                deliver(&self.subscribers, &topic, &source, data);
                None
            }
            event => Some(event),
        }
    }
}

/// Hand one message to every subscription of `wire_topic` that admits
/// `publisher`, counting what a full or refusing subscription drops, and
/// remove the subscriptions whose receiver is gone.
fn deliver(registry: &Registry, wire_topic: &str, publisher: &PeerId, payload: Vec<u8>) {
    let snapshot = registry.load();
    let Some(subscribers) = snapshot.get(wire_topic) else {
        return;
    };
    let closed = offer(subscribers, wire_topic, publisher, payload);
    drop(snapshot);
    if !closed.is_empty() {
        remove_subscribers(registry, wire_topic, &closed);
    }
}

/// Offer one message to the subscribers one registry snapshot holds for
/// `wire_topic`, and return those whose receiver is gone. The registry may
/// have been closed since the snapshot was read: a subscription that already
/// ended does not hand the message over.
fn offer(
    subscribers: &[Arc<Subscriber>],
    wire_topic: &str,
    publisher: &PeerId,
    payload: Vec<u8>,
) -> Vec<u64> {
    let publisher = defra_pinc::canonical_peer_id(publisher);
    let message = ApplicationTopicMessage {
        topic: application_topic(wire_topic),
        publisher: publisher.to_string(),
        payload,
    };
    let mut closed = Vec::new();
    for subscriber in subscribers {
        if subscriber
            .allowed
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(&publisher))
        {
            subscriber.losses.refused.fetch_add(1, Ordering::Relaxed);
            debug!(%publisher, topic = wire_topic, "dropped application topic message from a publisher the subscription does not admit");
            continue;
        }
        match subscriber.messages.try_send(message.clone()) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                subscriber.losses.full.fetch_add(1, Ordering::Relaxed);
                debug!(
                    topic = wire_topic,
                    "dropped application topic message for a full subscriber"
                );
            }
            Err(mpsc::error::TrySendError::Closed(_)) => closed.push(subscriber.id),
        }
    }
    closed
}

pub(crate) fn is_wire_topic(topic: &str) -> bool {
    topic.starts_with(APPLICATION_TOPIC_PREFIX)
}

fn wire_topic(topic: &str) -> Result<String, P2PError> {
    if topic.is_empty()
        || topic.starts_with('/')
        || topic.ends_with('/')
        || topic.split('/').any(str::is_empty)
    {
        return Err(P2PError::InvalidInput(
            "application topic name must be non-empty and must not start, end, or repeat '/'"
                .to_owned(),
        ));
    }
    if topic.len() > MAX_APPLICATION_TOPIC_NAME {
        return Err(P2PError::InvalidInput(format!(
            "application topic name is {} bytes, over the {MAX_APPLICATION_TOPIC_NAME} byte limit",
            topic.len()
        )));
    }
    Ok(format!("{APPLICATION_TOPIC_PREFIX}{topic}"))
}

fn application_topic(wire_topic: &str) -> String {
    wire_topic
        .strip_prefix(APPLICATION_TOPIC_PREFIX)
        .unwrap_or(wire_topic)
        .to_owned()
}

#[cfg(test)]
#[path = "application_topics_tests.rs"]
mod tests;

//! Application-owned publish/subscribe topics on pinc's raw topic layer.

use std::sync::Arc;

use p2p::pinc::PincTransport;
use p2p::rt::mpsc;
use p2p::transport::PeerId;
use p2p::{P2PTransport, TransportEvent};
use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, SegQueue};
use tracing::{debug, warn};

use crate::P2PError;

/// The prefix that keeps application topics out of DefraDB's own topic space.
pub const APPLICATION_TOPIC_PREFIX: &str = "/defra-app/";

/// The largest application topic payload, bounded by pinc's topic message.
pub const MAX_APPLICATION_TOPIC_PAYLOAD: usize = p2p::pinc::MAX_TOPIC_PAYLOAD;

const SUBSCRIPTION_CAPACITY: usize = 64;

type TopicSubscribers = HopscotchMap<String, Arc<SegQueue<Subscriber>>, RandomState>;

/// One application topic message, attributed to the pinc identity that
/// signed and published it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationTopicMessage {
    pub topic: String,
    pub publisher: String,
    pub payload: Vec<u8>,
}

/// A bounded stream of messages on one application topic.
pub struct ApplicationTopicSubscription {
    topic: String,
    messages: mpsc::Receiver<ApplicationTopicMessage>,
}

impl ApplicationTopicSubscription {
    /// The application topic name, without the `/defra-app/` wire prefix.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// The next message, or `None` when the node's topic registry stops.
    pub async fn recv(&mut self) -> Option<ApplicationTopicMessage> {
        self.messages.recv().await
    }
}

struct Subscriber {
    messages: mpsc::Sender<ApplicationTopicMessage>,
}

/// The pinc peer's application topic registry. It reuses the peer's raw topic
/// commands and dispatches only wire topics under [`APPLICATION_TOPIC_PREFIX`].
#[derive(Clone)]
pub struct ApplicationTopics {
    transport: PincTransport,
    subscribers: Arc<TopicSubscribers>,
}

impl ApplicationTopics {
    pub(super) fn new(transport: PincTransport) -> Self {
        Self {
            transport,
            subscribers: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
        }
    }

    /// Subscribe `topic` to the application namespace. The wire name is
    /// `"/defra-app/<topic>"`.
    pub async fn subscribe(&self, topic: &str) -> Result<ApplicationTopicSubscription, P2PError> {
        let wire_topic = wire_topic(topic)?;
        let (messages, receiver) = mpsc::channel(SUBSCRIPTION_CAPACITY);
        let subscriber = Subscriber { messages };
        let topic_subscribers = self
            .subscribers
            .compute(wire_topic.clone(), |current| {
                let subscribers = current
                    .cloned()
                    .unwrap_or_else(|| Arc::new(SegQueue::new()));
                subscribers.push(subscriber);
                Some(subscribers)
            })
            .expect("application topic compute inserts");
        if let Err(error) = self.transport.subscribe_raw(wire_topic).await {
            drop(topic_subscribers);
            return Err(P2PError::Transport(error.to_string()));
        }
        Ok(ApplicationTopicSubscription {
            topic: topic.to_owned(),
            messages: receiver,
        })
    }

    /// Publish `payload` on the application topic `topic`.
    pub async fn publish(&self, topic: &str, payload: Vec<u8>) -> Result<String, P2PError> {
        let wire_topic = wire_topic(topic)?;
        if payload.len() > MAX_APPLICATION_TOPIC_PAYLOAD {
            return Err(P2PError::InvalidInput(format!(
                "application topic payload is {} bytes, over the {} byte limit",
                payload.len(),
                MAX_APPLICATION_TOPIC_PAYLOAD
            )));
        }
        self.transport
            .publish_raw(wire_topic, payload)
            .await
            .map(|id| id.to_string())
            .map_err(|error| P2PError::Transport(error.to_string()))
    }

    /// Take an application message out of the transport event stream. A
    /// message whose publisher is revoked is dropped.
    pub(crate) async fn route<T>(&self, event: TransportEvent<T>) -> Option<TransportEvent<T>> {
        let TransportEvent::GossipRawMessage {
            propagation_source,
            source,
            message_id,
            topic,
            data,
        } = event
        else {
            return Some(event);
        };
        if !is_wire_topic(&topic) {
            return Some(TransportEvent::GossipRawMessage {
                propagation_source,
                source,
                message_id,
                topic,
                data,
            });
        }
        match self.transport.is_peer_revoked(&source).await {
            Ok(revoked) => {
                deliver_application_message(&self.subscribers, &topic, &source, data, revoked)
            }
            Err(error) => {
                warn!(publisher = %source, topic, %error, "dropped application topic message whose publisher revocation could not be checked")
            }
        }
        None
    }
}

fn deliver_application_message(
    topic_subscribers: &TopicSubscribers,
    wire_topic: &str,
    publisher: &PeerId,
    payload: Vec<u8>,
    revoked: bool,
) {
    if revoked {
        debug!(publisher = %publisher, topic = wire_topic, "dropped revoked application topic message");
        return;
    }
    let Some(subscribers) = topic_subscribers.get(wire_topic) else {
        return;
    };
    let topic = application_topic(wire_topic);
    let message = ApplicationTopicMessage {
        topic,
        publisher: publisher.to_string(),
        payload,
    };
    let mut keep = Vec::new();
    while let Some(subscriber) = subscribers.pop() {
        match subscriber.messages.try_send(message.clone()) {
            Ok(()) => keep.push(subscriber),
            Err(mpsc::error::TrySendError::Full(_)) => {
                debug!("dropped application topic message for a full subscriber");
                keep.push(subscriber);
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
    for subscriber in keep {
        subscribers.push(subscriber);
    }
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
    Ok(format!("{APPLICATION_TOPIC_PREFIX}{topic}"))
}

fn application_topic(wire_topic: &str) -> String {
    wire_topic
        .strip_prefix(APPLICATION_TOPIC_PREFIX)
        .unwrap_or(wire_topic)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn application_topics_are_namespaced_away_from_defradb_topics() {
        assert_eq!(wire_topic("station/up").unwrap(), "/defra-app/station/up");
        assert_ne!(wire_topic("encryption").unwrap(), p2p::ENCRYPTION_TOPIC);
        assert_ne!(
            wire_topic("doc/1").unwrap(),
            p2p::DefraTopic::document("1").to_string()
        );
    }

    #[test]
    fn empty_topic_segments_are_refused() {
        assert_eq!(
            wire_topic("station//up").unwrap_err().to_string(),
            "invalid request: application topic name must be non-empty and must not start, end, or repeat '/'"
        );
        assert!(wire_topic("").is_err());
        assert!(wire_topic("/station").is_err());
        assert!(wire_topic("station/").is_err());
    }

    #[test]
    fn routing_attributes_messages_and_drops_revoked_publishers() {
        let subscribers = Arc::new(TopicSubscribers::with_hasher(RandomState::default()));
        let (messages, mut subscription) = mpsc::channel(1);
        let wire_topic = wire_topic("station/up").unwrap();
        subscribers
            .compute(wire_topic.clone(), |current| {
                let subscribers = current
                    .cloned()
                    .unwrap_or_else(|| Arc::new(SegQueue::new()));
                subscribers.push(Subscriber { messages });
                Some(subscribers)
            })
            .unwrap();
        let publisher = PeerId::new("00".repeat(32));

        deliver_application_message(
            &subscribers,
            &wire_topic,
            &publisher,
            b"here".to_vec(),
            false,
        );
        let message = workers::block_on(subscription.recv())
            .expect("test worker")
            .expect("message delivered");
        assert_eq!(message.topic, "station/up");
        assert_eq!(message.publisher, publisher.to_string());
        assert_eq!(message.payload, b"here");

        deliver_application_message(
            &subscribers,
            &wire_topic,
            &publisher,
            b"revoked".to_vec(),
            true,
        );
        assert!(
            workers::block_on(p2p::rt::time::timeout(
                Duration::from_millis(50),
                subscription.recv()
            ))
            .expect("test worker")
            .is_err(),
            "a revoked publisher's message reached the subscription"
        );
    }
}

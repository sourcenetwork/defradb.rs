//! Embedder application topics over pinc (`defra.node.p2p_application_topics`).
//!
//! Application topics are a Rust embedder API with no HTTP, CLI or Go
//! surface, so these actions run under the in-process client only; under any
//! other client they stop with `unsupported op`.

use std::sync::Arc;
use std::time::Duration;

use defra_node::{Node, P2pTopicPublishers, P2pTopicSubscription};
use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, SegQueue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

const TOPIC_SETTLE: Duration = Duration::from_millis(250);

/// The application topic subscriptions a test keeps, by name. Each name holds
/// a one-slot queue, so a subscription is taken out to read and put back.
#[derive(Clone)]
pub struct KeptTopics(Arc<HopscotchMap<String, Arc<SegQueue<P2pTopicSubscription>>, RandomState>>);

impl Default for KeptTopics {
    fn default() -> Self {
        Self(Arc::new(HopscotchMap::with_hasher(RandomState::default())))
    }
}

/// What reads a kept subscription while the test holds it.
trait ReadTopicSubscription<R>: FnOnce(&mut P2pTopicSubscription) -> R {}

impl<R, F> ReadTopicSubscription<R> for F where F: FnOnce(&mut P2pTopicSubscription) -> R {}

impl KeptTopics {
    fn keep(&self, name: &str, subscription: P2pTopicSubscription) {
        let slot = Arc::new(SegQueue::new());
        slot.push(subscription);
        self.0.insert(name.to_owned(), slot);
    }

    fn with<R, F>(&self, name: &str, read: F) -> Result<R, Failure>
    where
        F: ReadTopicSubscription<R>,
    {
        let slot = self
            .0
            .get(name)
            .ok_or_else(|| Failure::operation(format!("no topic subscription {name}")))?;
        let mut subscription = slot
            .pop()
            .ok_or_else(|| Failure::operation(format!("topic subscription {name} is in use")))?;
        let result = read(&mut subscription);
        slot.push(subscription);
        Ok(result)
    }
}

fn in_process(state: &State, name: &str, op: &str) -> Result<Arc<Node>, Failure> {
    state.node(name)?.node.clone().ok_or_else(|| {
        Failure::unsupported(format!(
            "{op}: application topics are an embedder API with no HTTP, CLI or Go surface"
        ))
    })
}

/// Node `name`'s pinc peer id.
fn peer_id(state: &State, name: &str, op: &str) -> Result<String, Failure> {
    let node = in_process(state, name, op)?;
    crate::actions::stream::peer_id(state, &node)
}

/// This node subscribes to `topic`, kept as `name` (the topic when unset),
/// admitting messages from the nodes `publishers` names, or from any
/// admitted peer when `anyAdmittedPeer` is set.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeP2pTopic {
    pub topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub publishers: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any_admitted_peer: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for SubscribeP2pTopic {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let node = in_process(state, self.common.node(), Self::name())?;
        let publishers = match self.any_admitted_peer {
            true => P2pTopicPublishers::AnyAdmittedPeer,
            false => P2pTopicPublishers::Only(
                self.publishers
                    .iter()
                    .map(|name| peer_id(state, name, Self::name()))
                    .collect::<Result<_, _>>()?,
            ),
        };
        let subscription = state
            .block_on(node.subscribe_p2p_topic(&self.topic, publishers))
            .map_err(|e| Failure::operation(e.to_string()))?;
        state
            .topics
            .keep(self.name.as_deref().unwrap_or(&self.topic), subscription);
        Ok(json!({}))
    }
}

/// This node publishes `payload` (or `size` bytes of `7`) on `topic`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishP2pTopic {
    pub topic: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub payload: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for PublishP2pTopic {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let node = in_process(state, self.common.node(), Self::name())?;
        let payload = match self.size {
            Some(size) => vec![7; size],
            None => self.payload.clone().into_bytes(),
        };
        state
            .block_on(node.publish_p2p_topic(&self.topic, payload))
            .map_err(|e| Failure::operation(e.to_string()))?;
        Ok(json!({}))
    }
}

/// Reads subscription `name`: waits up to `waitMillis` (5 s when unset) for
/// `count` messages, then answers `{"messages": [{"topic", "publisher",
/// "payload"}], "droppedFull", "refusedPublishers"}`, each publisher named
/// by its test node. With `count` 0 it waits the whole time and answers what
/// arrived. With `untilDroppedFull`, it first reads nothing until the
/// subscription has dropped that many messages for being full (or the wait
/// ends), waits for the full-drop count to stop moving, then takes what the
/// subscription holds. When the subscription ends (its node shut down), the
/// read stops and the answer also carries `"ended": true`. The subscription
/// can be read after its node closed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiveP2pTopic {
    pub name: String,
    #[serde(default)]
    pub count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_dropped_full: Option<u64>,
    /// The test nodes a publisher may be, to name it by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ReceiveP2pTopic {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        // A closed node keeps no slot, but its subscription is still read.
        if state.node(self.common.node()).is_ok() {
            in_process(state, self.common.node(), Self::name())?;
        }
        let names = self
            .nodes
            .iter()
            .map(|name| Ok((peer_id(state, name, Self::name())?, name.clone())))
            .collect::<Result<Vec<_>, Failure>>()?;
        let wait = Duration::from_millis(self.wait_millis.unwrap_or(5_000));
        state.topics.with(&self.name, |subscription| {
            let deadline = std::time::Instant::now() + wait;
            let mut messages = Vec::new();
            let mut ended = false;
            if let Some(dropped) = self.until_dropped_full {
                while subscription.dropped_full() < dropped && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                wait_for_stable_drops(subscription, deadline);
                while let Some(message) = subscription.try_recv() {
                    messages.push(message);
                }
            }
            while self.until_dropped_full.is_none()
                && (self.count == 0 || messages.len() < self.count)
            {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    break;
                }
                match state.block_on(workers::timeout(left, subscription.recv())) {
                    Ok(Some(message)) => messages.push(message),
                    Ok(None) => {
                        ended = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
            let mut answer = json!({
                "messages": messages
                    .iter()
                    .map(|message| json!({
                        "topic": message.topic,
                        "publisher": names
                            .iter()
                            .find(|(peer, _)| *peer == message.publisher)
                            .map_or(message.publisher.as_str(), |(_, name)| name.as_str()),
                        "payload": String::from_utf8_lossy(&message.payload),
                    }))
                    .collect::<Vec<_>>(),
                "droppedFull": subscription.dropped_full(),
                "refusedPublishers": subscription.refused_publishers(),
            });
            if ended {
                answer["ended"] = json!(true);
            }
            answer
        })
    }
}

fn wait_for_stable_drops(subscription: &P2pTopicSubscription, deadline: std::time::Instant) {
    let mut dropped = subscription.dropped_full();
    let mut quiet_until = std::time::Instant::now() + TOPIC_SETTLE;
    while std::time::Instant::now() < quiet_until && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        let now = std::time::Instant::now();
        let current = subscription.dropped_full();
        if current != dropped {
            dropped = current;
            quiet_until = now + TOPIC_SETTLE;
        }
    }
}

macro_rules! topic_action {
    ($action:ident) => {
        impl Action for $action {
            type TState = State;

            fn execute(&self, state: &mut State) {
                crate::scenario::execute(self, state);
            }
        }
    };
}

topic_action!(SubscribeP2pTopic);
topic_action!(PublishP2pTopic);
topic_action!(ReceiveP2pTopic);

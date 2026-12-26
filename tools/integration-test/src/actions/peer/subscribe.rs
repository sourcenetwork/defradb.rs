use std::sync::Arc;
use std::time::Duration;

use defra_node::QueryRequest;
use defra_p2p_adapter::rpc::{Item, RpcSubscription};
use rapidhash::{HashMapExt, RapidHashMap};
use regolith::sync::{Atom, Mutex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::call::peer_client;
use crate::actions::peer::support::failed;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// How long a read waits for each item it still expects.
const ITEM_WAIT: Duration = Duration::from_secs(10);

/// What a peer streams.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PeerStream {
    /// A GraphQL subscription.
    Subscription(String),
    /// The node's event bus, of the events the name selects or of all.
    Events(Option<String>),
}

/// The streams the test keeps open on peers, by name. Shared by every clone of
/// the state; dropping one ends it, and frees its place on the peer.
#[derive(Clone, Default)]
pub struct PeerStreams(Arc<Atom<RapidHashMap<String, Arc<Mutex<RpcSubscription>>>>>);

impl PeerStreams {
    fn keep(&self, name: &str, stream: RpcSubscription) {
        let stream = Arc::new(Mutex::new(stream));
        self.0.rcu(|open| {
            let mut next = open.clone();
            next.insert(name.to_owned(), stream.clone());
            next
        });
    }

    fn get(&self, name: &str) -> Option<Arc<Mutex<RpcSubscription>>> {
        self.0.load().get(name).cloned()
    }

    fn end(&self, name: &str) {
        self.0.rcu(|open| {
            let mut next = RapidHashMap::with_capacity(open.len());
            for (key, value) in open {
                if key != name {
                    next.insert(key.clone(), value.clone());
                }
            }
            next
        });
    }
}

/// Opens a subscription or the event stream on `target` over P2P, from this
/// node, as the client identity (see [`CallPeer`](super::CallPeer)), and keeps
/// it under `name` until the test reads it to its end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribePeer {
    pub target: String,
    pub name: String,
    pub stream: PeerStream,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Default for SubscribePeer {
    fn default() -> Self {
        Self {
            target: String::new(),
            name: String::new(),
            stream: PeerStream::Events(None),
            expected_error: None,
            common: Common::default(),
        }
    }
}

impl Op for SubscribePeer {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &Value::Null
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let client = peer_client(state, &self.common, Self::name(), &self.target, None)?;
        let opened = match &self.stream {
            PeerStream::Subscription(query) => {
                state.block_on(client.subscribe(QueryRequest::new(query.as_str())))
            }
            PeerStream::Events(event) => state.block_on(client.events(event.clone())),
        };
        state.peer_streams.keep(&self.name, opened.map_err(failed)?);
        Ok(json!({}))
    }
}

impl Action for SubscribePeer {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Reads `count` items of the stream kept under `name`, each within a
/// deadline, as JSON; `resync` stands for a subscription that lost changes.
/// With `untilEnd` it then reads to the stream's `complete`, which ends it: an
/// error the peer ends the stream with fails the read with it, and a stream
/// cut before its end does too.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadPeerStream {
    pub name: String,
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub until_end: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Default for ReadPeerStream {
    fn default() -> Self {
        Self {
            name: String::new(),
            count: 0,
            until_end: false,
            expected_data: Value::Null,
            expected_error: None,
            common: Common::default(),
        }
    }
}

impl Op for ReadPeerStream {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let stream = state
            .peer_streams
            .get(&self.name)
            .ok_or_else(|| Failure::operation(format!("no open peer stream {}", self.name)))?;
        let mut items = Vec::new();
        let mut complete = false;
        let read = state.block_on(async {
            let mut stream = stream.lock().await;
            while items.len() < self.count || (self.until_end && !complete) {
                match workers::timeout(ITEM_WAIT, stream.next()).await {
                    Err(_) => {
                        return Err(Failure::operation("the stream gave no item in time".into()))
                    }
                    Ok(None) if items.len() < self.count => {
                        return Err(Failure::operation(format!(
                            "the stream completed after {} of {} items",
                            items.len(),
                            self.count
                        )))
                    }
                    Ok(None) => complete = true,
                    Ok(Some(Err(error))) => return Err(failed(error)),
                    Ok(Some(Ok(Item::Resync))) => items.push(json!("resync")),
                    Ok(Some(Ok(Item::Data(body)))) => {
                        items.push(serde_json::from_slice(&body).map_err(|error| {
                            Failure::operation(format!("an item that is not JSON: {error}"))
                        })?)
                    }
                }
            }
            Ok(())
        });
        read?;
        if complete {
            state.peer_streams.end(&self.name);
        }
        Ok(json!({ "items": items, "complete": complete }))
    }
}

impl Action for ReadPeerStream {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

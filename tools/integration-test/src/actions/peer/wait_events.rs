use std::time::Duration;

use rapidhash::{HashSetExt, RapidHashSet};

use crate::actions::peer::support::addresses_of;
use crate::actions::shared::{EventType, Topic};
use crate::nodes::peer_id;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Waits for peers to join or leave topics, or starts listening for the peer events.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitForPeersEvents {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_type: Option<EventType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topics: Option<Vec<Topic>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start: bool,
    /// Wait for each of these nodes to open a connection to this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected: Option<Vec<String>>,
    /// Watch for `millis` and fail if any of these nodes opens a connection
    /// to this one meanwhile, as a redial after a disconnect would.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stays_disconnected: Option<Vec<String>>,
    /// Wait for each of these nodes to lose its last connection to this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disconnected: Option<Vec<String>>,
    /// Wait for this many gossip heads dropped past a deferral budget, and
    /// return how many were dropped and from how many peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gossip_dropped: Option<usize>,
    /// Wait for this many committed writes whose gossip broadcast was dropped
    /// or failed (`p2p-broadcast-dropped`), and return how many distinct roots
    /// were reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broadcast_dropped: Option<usize>,
    /// Wait until the node read a peer exchange list from each of these
    /// nodes and every discovery dial the list scheduled landed or failed
    /// (pinc). A list is sent only by a node holding other peers when the
    /// two connect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peers_learned: Option<Vec<String>>,
    /// Wait until the initial replay this node sends to the named node, its
    /// replicator, finished (`ReplicatorCompleted`). Recording must start
    /// before the replicator is added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replicator_completed: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for WaitForPeersEvents {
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
        self.common.plain(Self::name())?;
        let node = state.node(self.common.node())?;
        if self.start {
            node.watch_harness().map_err(Failure::unsupported)?;
            return Ok(json!({}));
        }
        let deadline = Duration::from_millis(self.millis.unwrap_or(5000));
        if let Some(count) = self.gossip_dropped {
            let events = node.events_harness().map_err(Failure::operation)?;
            let dropped = events
                .gossip_dropped_harness(count, deadline)
                .map_err(Failure::operation)?;
            let peers: RapidHashSet<&str> =
                dropped.iter().map(|event| event.peer_id.as_str()).collect();
            let roots: RapidHashSet<String> =
                dropped.iter().map(|event| event.cid.to_string()).collect();
            return Ok(json!({ "dropped": roots.len(), "peers": peers.len() }));
        }
        if let Some(count) = self.broadcast_dropped {
            let events = node.events_harness().map_err(Failure::operation)?;
            let dropped = events
                .broadcast_dropped_harness(count, deadline)
                .map_err(Failure::operation)?;
            let roots: RapidHashSet<String> =
                dropped.iter().map(|event| event.cid.to_string()).collect();
            return Ok(json!({ "dropped": roots.len() }));
        }
        if let Some(peers) = &self.connected {
            let mut wanted = RapidHashSet::with_capacity(peers.len());
            for peer in peers {
                let addresses = addresses_of(state, &[peer.as_str()])?;
                let id = addresses.first().map(|a| peer_id(a)).unwrap_or_default();
                wanted.insert(id.to_owned());
            }
            node.events()?.connected(wanted, deadline)?;
            return Ok(json!({}));
        }
        if let Some(peers) = &self.stays_disconnected {
            let mut watched = RapidHashSet::with_capacity(peers.len());
            for peer in peers {
                let addresses = addresses_of(state, &[peer.as_str()])?;
                // An unnamed peer could never connect, so the window would
                // pass without watching anyone: refuse it.
                let address = addresses.first().ok_or_else(|| {
                    Failure::operation(format!("{peer} has no address to name it by"))
                })?;
                let id = peer_id(address);
                watched.insert(id.to_owned());
            }
            node.events()?.no_connection(watched, deadline)?;
            return Ok(json!({}));
        }
        if let Some(peers) = &self.disconnected {
            let mut wanted = RapidHashSet::with_capacity(peers.len());
            for peer in peers {
                let addresses = addresses_of(state, &[peer.as_str()])?;
                let id = addresses.first().map(|a| peer_id(a)).unwrap_or_default();
                wanted.insert(id.to_owned());
            }
            node.events()?.disconnected(wanted, deadline)?;
            return Ok(json!({}));
        }
        if let Some(target) = &self.replicator_completed {
            let addresses = addresses_of(state, &[target.as_str()])?;
            let address = addresses.first().ok_or_else(|| {
                Failure::operation(format!("{target} has no address to name it by"))
            })?;
            node.events()?
                .replicator_completed(peer_id(address), deadline)?;
            return Ok(json!({}));
        }
        if let Some(from) = &self.peers_learned {
            let mut peers = Vec::with_capacity(from.len());
            for name in from {
                let addresses = addresses_of(state, &[name.as_str()])?;
                let address = addresses.first().ok_or_else(|| {
                    Failure::operation(format!("{name} has no address to name it by"))
                })?;
                peers.push(peer_id(address).to_owned());
            }
            node.events()?.peers_learned(peers, deadline)?;
            return Ok(json!({}));
        }
        let mut wanted = RapidHashSet::new();
        for topic in self.topics.iter().flatten() {
            for peer in &topic.peers {
                let addresses = addresses_of(state, &[peer.as_str()])?;
                let id = addresses.first().map(|a| peer_id(a)).unwrap_or_default();
                wanted.insert((topic.topic.as_str().to_owned(), id.to_owned()));
            }
        }
        let kind = match self.event_type.unwrap_or_default() {
            EventType::Joined => "JOINED",
            EventType::Left => "LEFT",
        };
        let events = node.events_harness().map_err(Failure::operation)?;
        events
            .topics_harness(wanted, kind, deadline)
            .map_err(Failure::operation)?;
        Ok(json!({}))
    }
}

impl Action for WaitForPeersEvents {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

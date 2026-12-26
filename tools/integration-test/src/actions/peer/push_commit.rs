use std::sync::Arc;
use std::time::Duration;

use regolith::sync::SegQueue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use testo::prelude::*;

use crate::actions::peer::support::addresses_of;
use crate::actions::BlocksAbsent;
use crate::hostile::blocks::{author, genesis, Fields};
use crate::hostile::peer::HostilePeer;
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use document::NormalValue;

/// Pushes a new document's root to `target` the way a replicator pushes a
/// head, from a peer that is not a defra node: an in-process pinc peer with
/// its own key builds a genesis of `fields` for the collection
/// `collection_id` at version `version_id`, signs its composite, and sends
/// the composite alone in one PushLog. The target then holds a root whose
/// links it lacks and keeps a pending fetch for the rest. Fails with the
/// refusal the target answers.
///
/// The pusher stays connected until the test ends and holds the target's
/// block requests open without answering them, so the fetch keeps its source
/// and its slot. The result names the pusher's own peer ID as `peerID`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushCommit {
    pub target: String,
    pub collection_id: Text,
    pub version_id: Text,
    /// String and integer field values, by field name.
    pub fields: Map<String, Value>,
    /// Answer the target's CAR requests with the pushed blocks this many
    /// milliseconds after each request. `None` holds them open unanswered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_sync_delay_ms: Option<u64>,
    /// Composite priority before signing. Ordinary genesis commits use one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<u64>,
    /// Announce the signature CID instead of the composite's own CID.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mismatch_cid: bool,
    /// Check that neither the actual nor the announced root was stored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expect_root_absent: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl PushCommit {
    fn fields(&self) -> Result<Fields, Failure> {
        let mut fields = Vec::with_capacity(self.fields.len());
        for (name, value) in &self.fields {
            let value = match value {
                Value::String(text) => NormalValue::String(text.clone()),
                Value::Number(number) => match number.as_i64() {
                    Some(int) => NormalValue::Int(int),
                    None => return Err(unsupported_value(name, value)),
                },
                _ => return Err(unsupported_value(name, value)),
            };
            fields.push((name.clone(), value));
        }
        Ok(Fields::new(fields))
    }
}

fn unsupported_value(name: &str, value: &Value) -> Failure {
    Failure::unsupported(format!("PushCommit field {name} value {value}"))
}

/// The pushers a test keeps connected after their push, dropped with the
/// test's state.
#[derive(Clone)]
pub struct KeptPushers(Arc<SegQueue<HostilePeer>>);

impl Default for KeptPushers {
    fn default() -> Self {
        Self(Arc::new(SegQueue::new()))
    }
}

impl KeptPushers {
    pub fn keep(&self, peer: HostilePeer) {
        self.0.push(peer);
    }
}

impl Op for PushCommit {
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
        let addresses = addresses_of(state, &[self.target.as_str()])?;
        let fragment = genesis(
            &self.fields()?,
            self.version_id.as_str(),
            &author(0x11),
            self.priority.unwrap_or(1),
        );
        let root = fragment.root;
        let announced = if self.mismatch_cid {
            fragment.signature
        } else {
            root
        };
        let collection_id = self.collection_id.as_str().to_owned();
        let block_sync_delay = self.block_sync_delay_ms.map(Duration::from_millis);
        let (peer, reply) = edge::testing::edge()
            .block_on(async move {
                let peer = match block_sync_delay {
                    Some(delay) => {
                        HostilePeer::dial_serving_blocks_after(&addresses, fragment.clone(), delay)
                            .await
                    }
                    None => HostilePeer::dial(&addresses).await,
                };
                let reply = peer.push_root(&fragment, announced, &collection_id).await;
                (peer, reply)
            })
            .map_err(|e| Failure::operation(format!("push did not run: {e}")))?;
        let peer_id = peer.peer_id();
        // Dropping the pusher closes its connection and the requests it
        // holds, and the target's fetch then settles and frees its slot.
        state.pushers.keep(peer);
        // Expected errors don't yield captures, so check the CIDs here.
        if self.expect_root_absent {
            let mut cids = Vec::with_capacity(if self.mismatch_cid { 2 } else { 1 });
            cids.push(root.to_string().into());
            if self.mismatch_cid {
                cids.push(announced.to_string().into());
            }
            BlocksAbsent {
                cids,
                common: Common {
                    node: Some(self.target.clone()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .run(state)?;
        }
        match reply.err_message {
            Some(refusal) => Err(Failure::operation(refusal)),
            None => Ok(json!({ "peerID": peer_id })),
        }
    }
}

impl Action for PushCommit {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

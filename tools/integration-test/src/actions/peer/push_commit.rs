use std::sync::Arc;
use std::time::{Duration, Instant};

use regolith::sync::SegQueue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use testo::prelude::*;

use crate::actions::peer::support::addresses_of;
use crate::actions::BlocksAbsent;
use crate::hostile::blocks::{author, empty_update, genesis, identity_author, Fields};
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
    /// Composite priority before signing. Ordinary genesis commits use one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<u64>,
    /// Announce the signature CID instead of the composite's own CID.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mismatch_cid: bool,
    /// Check that neither the actual nor the announced root was stored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expect_root_absent: bool,
    /// Push an owner update first, wait for it to be held as a pending DAG,
    /// then push and serve its genesis. The update is signed by `OWNER` so
    /// the test can read the merged document as that identity.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub before_genesis: bool,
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
        let signer = if self.before_genesis {
            identity_author(1)
        } else {
            author(0x11)
        };
        let fragment = genesis(
            &self.fields()?,
            self.version_id.as_str(),
            &signer,
            self.priority.unwrap_or(1),
        );
        if self.before_genesis {
            return self.push_before_genesis(state, &addresses, &fragment, &signer);
        }
        let root = fragment.root;
        let announced = if self.mismatch_cid {
            fragment.signature
        } else {
            root
        };
        let collection_id = self.collection_id.as_str().to_owned();
        let (peer, reply) = edge::testing::edge()
            .block_on(async move {
                let peer = HostilePeer::dial(&addresses).await;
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

impl PushCommit {
    fn push_before_genesis(
        &self,
        state: &State,
        addresses: &[String],
        genesis: &crate::hostile::blocks::Fragment,
        signer: &crate::hostile::blocks::Author,
    ) -> Result<Value, Failure> {
        let collection_id = self.collection_id.as_str().to_owned();
        let update = empty_update(genesis, self.version_id.as_str(), signer, 2);
        let (update_peer, genesis_peer, reply) = edge::testing::edge()
            .block_on(async {
                let update_peer = HostilePeer::dial_serving(addresses, update.blocks.clone()).await;
                let genesis_peer =
                    HostilePeer::dial_serving(addresses, genesis.blocks.clone()).await;
                let reply = update_peer
                    .push_root(&update, update.root, &collection_id)
                    .await;
                (update_peer, genesis_peer, reply)
            })
            .map_err(|error| Failure::operation(format!("update push did not run: {error}")))?;
        if let Some(refusal) = reply.err_message {
            return Err(Failure::operation(refusal));
        }

        wait_for_pending_dag(state, &self.target)?;

        let reply = edge::testing::edge()
            .block_on(genesis_peer.push_root(genesis, genesis.root, &collection_id))
            .map_err(|error| Failure::operation(format!("genesis push did not run: {error}")))?;
        if let Some(refusal) = reply.err_message {
            return Err(Failure::operation(refusal));
        }

        let peer_id = update_peer.peer_id();
        state.pushers.keep(update_peer);
        state.pushers.keep(genesis_peer);
        Ok(json!({
            "peerID": peer_id,
            "docID": genesis.doc_id,
            "genesisCID": genesis.root.to_string(),
            "updateCID": update.root.to_string(),
        }))
    }
}

fn wait_for_pending_dag(state: &State, target: &str) -> Result<(), Failure> {
    let node = state.node(target)?;
    let p2p = node.embedded().and_then(|node| node.p2p()).ok_or_else(|| {
        Failure::unsupported(format!("PushCommit targets non-embedded node {target}"))
    })?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = state
            .block_on(p2p.sync_status())
            .map_err(|error| Failure::operation(error.to_string()))?;
        if status
            .get("pending_dags")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Failure::operation(format!(
                "update root was not held as a pending DAG on {target}"
            )));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Action for PushCommit {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::kept_peers::{collection_id, take};
use super::poll::{self, Seen};
use crate::actions::peer::support::{addresses_of, failed};
use crate::hostile::view_peer::HoldingPeer;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use defra_node::ReplicationFilters;

/// How long a push that should not be sent is waited for.
const SETTLE: Duration = Duration::from_secs(2);

/// Has the node replicate `view` to a peer that leaves each push it gets
/// unanswered until [`ExpectHeldViewPushes`] releases it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HoldViewPushes {
    pub view: String,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for HoldViewPushes {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &Value::Null
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let addresses = addresses_of(state, &[self.common.node()])?;
        let (peer, own) = edge::testing::edge()
            .block_on(async move {
                let peer = HoldingPeer::dial(&addresses).await;
                let own = peer.addresses().await;
                (peer, own)
            })
            .map_err(|e| Failure::operation(e.to_string()))?;
        state.view_peers.holding.push(peer);
        // A view is named by its collection, as any replicated collection is.
        collection_id(state, self.common.node(), &self.view)?;
        let identity = self.common.client_identity(Self::name())?;
        let node = state.node_on(self.common.node())?;
        state
            .block_on(state.scope_as(None, identity).scoped(&node).add_replicator(
                &own,
                std::slice::from_ref(&self.view),
                ReplicationFilters::new(),
            ))
            .map_err(failed)?;
        Ok(json!({}))
    }
}

impl Action for HoldViewPushes {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Waits until `pushes` pushes reached the holding peer. With `release` it
/// first answers the ones held, then expects no push past `pushes` to come.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectHeldViewPushes {
    pub pushes: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub release: bool,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectHeldViewPushes {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &Value::Null
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let peer = take(&state.view_peers.holding, "holding peer")?;
        if self.release {
            peer.release();
            std::thread::sleep(SETTLE);
        }
        let reached = poll::until(
            &format!("{} view pushes", self.pushes),
            poll::timeout(None),
            || {
                Ok(match peer.received() {
                    n if n == self.pushes => Seen::Reached(json!({})),
                    n => Seen::Not(format!("{n} pushes")),
                })
            },
        );
        state.view_peers.holding.push(peer);
        reached
    }
}

impl Action for ExpectHeldViewPushes {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

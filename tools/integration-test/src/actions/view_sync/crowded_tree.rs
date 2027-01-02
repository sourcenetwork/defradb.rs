use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::kept_peers::{served, take};
use super::poll::{self, Seen};
use crate::actions::peer::support::addresses_of;
use crate::hostile::view_peer::CrowdedPeer;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Connects a peer that is not a defra node to the node. It answers a pull
/// of `view` with a tree whose nodes name as much as they can hold.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServeCrowdedTree {
    pub view: String,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ServeCrowdedTree {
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
        let definition = served(state, self.common.node(), &self.view)?
            .first()
            .map(|served| served.definition)
            .ok_or_else(|| Failure::operation(format!("{} serves nothing", self.view)))?;
        let peer = edge::testing::edge()
            .block_on(async move { CrowdedPeer::dial(&addresses, definition).await })
            .map_err(|e| Failure::operation(e.to_string()))?;
        state.view_peers.crowded.push(peer);
        Ok(json!({}))
    }
}

impl Action for ServeCrowdedTree {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Waits for a pull of the crowded tree to end, and expects the node to have
/// taken no more than `withinMillis` over what it was sent at once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectCrowdedTreeWalked {
    pub within_millis: u64,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectCrowdedTreeWalked {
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
        let peer = take(&state.view_peers.crowded, "crowded peer")?;
        let mut longest = 0;
        let ended = poll::until("a pull's end", poll::timeout(Some(120_000)), || {
            Ok(match peer.longest_wait() {
                Some(millis) => {
                    longest = millis;
                    Seen::Reached(json!({}))
                }
                None => Seen::Not("no pull ended".into()),
            })
        });
        state.view_peers.crowded.push(peer);
        ended?;
        if longest > self.within_millis {
            return Err(Failure::operation(format!(
                "the node took {longest} ms over the nodes it was sent, more than {}",
                self.within_millis
            )));
        }
        Ok(json!({}))
    }
}

impl Action for ExpectCrowdedTreeWalked {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

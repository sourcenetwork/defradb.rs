use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::kept_peers::{served, take};
use crate::actions::peer::support::addresses_of;
use crate::hostile::view_peer::{ForgedHistory, ForgedValue, ForgingPeer};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Connects a peer that is not a defra node to the node. It answers a pull
/// of `view` with a version that would follow the one the node serves, naming
/// `history`. A junk parent is sent as a block of 15 MiB. Its output's fields hold `value` when
/// there is one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServeForgedHistory {
    pub view: String,
    #[serde(default)]
    pub history: ForgedHistory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<ForgedValue>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ServeForgedHistory {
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
        let served = served(state, self.common.node(), &self.view)?
            .into_iter()
            .next()
            .ok_or_else(|| Failure::operation(format!("{} serves nothing", self.view)))?;
        let (history, value) = (self.history, self.value);
        let peer = edge::testing::edge()
            .block_on(async move { ForgingPeer::dial(&addresses, &served, history, value).await })
            .map_err(|e| Failure::operation(e.to_string()))?;
        state.view_peers.forging.push(peer);
        Ok(json!({}))
    }
}

impl Action for ServeForgedHistory {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Expects the node to have taken junk history from the forging peer, but
/// no more than `atMostBytes` of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectForgedHistoryTaken {
    pub at_most_bytes: usize,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectForgedHistoryTaken {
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
        let peer = take(&state.view_peers.forging, "forging peer")?;
        let sent = peer.junk_sent();
        state.view_peers.forging.push(peer);
        match sent {
            0 => Err(Failure::operation("the node asked for no history".into())),
            sent if sent > self.at_most_bytes => Err(Failure::operation(format!(
                "the node took {sent} bytes of history, more than {}",
                self.at_most_bytes
            ))),
            _ => Ok(json!({})),
        }
    }
}

impl Action for ExpectForgedHistoryTaken {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

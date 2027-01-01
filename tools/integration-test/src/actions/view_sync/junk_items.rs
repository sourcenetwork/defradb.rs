use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::kept_peers::{served, take};
use crate::actions::peer::support::addresses_of;
use crate::hostile::view_peer::{JunkKind, JunkPeer};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Connects a peer that is not a defra node to the node. It answers a pull
/// of `view` with the definition the node serves and a tree of `items`
/// entries of `kind`, none of which a version can be made of.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServeJunkItems {
    pub view: String,
    pub items: u32,
    #[serde(default)]
    pub kind: JunkKind,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ServeJunkItems {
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
        let (kind, items) = (self.kind, self.items);
        let peer = edge::testing::edge()
            .block_on(async move { JunkPeer::dial(&addresses, definition, kind, items).await })
            .map_err(|e| Failure::operation(e.to_string()))?;
        state.view_peers.junk.push(peer);
        Ok(json!({}))
    }
}

impl Action for ServeJunkItems {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Expects the node to have taken junk items from the junk peer, but no more
/// than `atMost` of them in any one pull.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectJunkItemsTaken {
    pub at_most: usize,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectJunkItemsTaken {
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
        let peer = take(&state.view_peers.junk, "junk peer")?;
        let taken = peer.most_taken();
        state.view_peers.junk.push(peer);
        match taken {
            0 => Err(Failure::operation("the node asked for no items".into())),
            taken if taken > self.at_most => Err(Failure::operation(format!(
                "the node took {taken} junk items in one pull, more than {}",
                self.at_most
            ))),
            _ => Ok(json!({})),
        }
    }
}

impl Action for ExpectJunkItemsTaken {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

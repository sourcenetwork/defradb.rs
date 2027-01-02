use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::kept_peers::{collection_id, served};
use crate::actions::peer::support::addresses_of;
use crate::hostile::stalling_peer::push_empty_items;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Connects a peer to the node that pushes it a version of `view` listing
/// `items` empty items, and expects the node to give no answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectPushUnanswered {
    pub view: String,
    pub items: usize,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectPushUnanswered {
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
        let node = self.common.node();
        let addresses = addresses_of(state, &[node])?;
        let served = served(state, node, &self.view)?
            .into_iter()
            .next()
            .ok_or_else(|| Failure::operation(format!("{} serves nothing", self.view)))?;
        let collection = collection_id(state, node, &self.view)?;
        let items = self.items;
        let reply = edge::testing::edge()
            .block_on(async move { push_empty_items(&addresses, collection, &served, items).await })
            .map_err(|e| Failure::operation(e.to_string()))?;
        match reply {
            None => Ok(json!({})),
            Some(reply) => Err(Failure::operation(format!(
                "the node read all {items} items and answered {:?}",
                reply.refusal
            ))),
        }
    }
}

impl Action for ExpectPushUnanswered {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

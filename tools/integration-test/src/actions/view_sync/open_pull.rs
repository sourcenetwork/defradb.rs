use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::kept_peers::{collection_id, served, take};
use crate::actions::peer::support::addresses_of;
use crate::hostile::view_peer::OpenPull;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use p2p::message::ViewRef;

/// Opens a pull of `view` from the node, and keeps it open for
/// [`ReadViewPull`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenViewPull {
    pub view: String,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for OpenViewPull {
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
        let view = ViewRef {
            collection: collection_id(state, self.common.node(), &self.view)?,
            definition,
        };
        let pull = edge::testing::edge()
            .block_on(async move { OpenPull::open(&addresses, view).await })
            .map_err(|e| Failure::operation(e.to_string()))?;
        state.view_peers.pulling.push(pull);
        Ok(json!({}))
    }
}

impl Action for OpenViewPull {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Asks for every item the node serves for `view` on the kept pull, and
/// expects the node to send `items` of them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadViewPull {
    pub view: String,
    pub items: usize,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ReadViewPull {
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
        let cids = served(state, self.common.node(), &self.view)?
            .into_iter()
            .map(|served| served.item_cid)
            .collect();
        let mut pull = take(&state.view_peers.pulling, "open pull")?;
        let (pull, sent) = edge::testing::edge()
            .block_on(async move {
                let sent = pull.read(cids).await;
                (pull, sent)
            })
            .map_err(|e| Failure::operation(e.to_string()))?;
        state.view_peers.pulling.push(pull);
        match sent == self.items {
            true => Ok(json!({})),
            false => Err(Failure::operation(format!(
                "the node sent {sent} items on the open pull, not {}",
                self.items
            ))),
        }
    }
}

impl Action for ReadViewPull {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

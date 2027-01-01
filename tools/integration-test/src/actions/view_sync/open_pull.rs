use std::time::Duration;

use defra_pinc::prolly_pull::MAX_NODES_PER_REQUEST;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::kept_peers::{collection_id, served, take};
use crate::actions::peer::support::addresses_of;
use crate::hostile::view_peer::OpenPull;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use p2p::message::ViewRef;

/// Opens a pull of the definition of `view` the node serves, and keeps it
/// open for [`ReadViewPull`]; with `refused`, expects the node to answer that
/// it does not serve that definition.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenViewPull {
    pub view: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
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
        match (pull, self.refused) {
            (Some(pull), false) => state.view_peers.pulling.push(pull),
            (None, true) => {}
            (Some(_), true) => {
                return Err(Failure::operation(format!(
                    "the node answered a pull of {}, which it was to refuse",
                    self.view
                )))
            }
            (None, false) => {
                return Err(Failure::operation(format!(
                    "the node refused a pull of {}",
                    self.view
                )))
            }
        }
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

/// Asks on the kept pull, in one request, for an item the node serves for
/// `view` and then 1,023 times for one it serves for `otherView`. Expects the
/// first item alone, within `withinMillis`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadForeignBlock {
    pub view: String,
    pub other_view: String,
    pub within_millis: u64,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ReadForeignBlock {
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
        let first = |view: &str| {
            served(state, node, view)?
                .first()
                .map(|served| served.item_cid)
                .ok_or_else(|| Failure::operation(format!("{view} serves nothing")))
        };
        let (item, foreign) = (first(&self.view)?, first(&self.other_view)?);
        let mut pull = take(&state.view_peers.pulling, "open pull")?;
        let (pull, took) = edge::testing::edge()
            .block_on(async move {
                let took = pull
                    .read_beside(item, foreign, MAX_NODES_PER_REQUEST - 1)
                    .await;
                (pull, took)
            })
            .map_err(|e| Failure::operation(e.to_string()))?;
        state.view_peers.pulling.push(pull);
        match took {
            Some(took) if took <= Duration::from_millis(self.within_millis) => Ok(json!({})),
            Some(took) => Err(Failure::operation(format!(
                "the node took {took:?} to answer, more than {} ms",
                self.within_millis
            ))),
            None => Err(Failure::operation("the node did not send the item".into())),
        }
    }
}

impl Action for ReadForeignBlock {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

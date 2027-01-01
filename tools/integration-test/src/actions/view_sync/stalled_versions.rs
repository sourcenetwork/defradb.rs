use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::kept_peers::{collection_id, served};
use super::poll::{self, Seen};
use crate::actions::peer::support::addresses_of;
use crate::hostile::stalling_peer::StallingPeer;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Connects a peer to the node that pushes it `versions` large versions of
/// `view`, each of a group of its own, and never answers a fetch of one.
/// Waits until `fetches` fetches of them wait on that peer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StallVersions {
    pub view: String,
    pub versions: usize,
    pub fetches: usize,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for StallVersions {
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
        let versions = self.versions;
        let peer = edge::testing::edge()
            .block_on(
                async move { StallingPeer::dial(&addresses, collection, &served, versions).await },
            )
            .map_err(|e| Failure::operation(e.to_string()))?;
        let stalled = poll::until(
            &format!("{} stalled fetches", self.fetches),
            poll::timeout(None),
            || {
                Ok(match peer.asked() {
                    n if n >= self.fetches => Seen::Reached(json!({})),
                    n => Seen::Not(format!("{n} fetches")),
                })
            },
        );
        state.view_peers.stalling.push(peer);
        stalled
    }
}

impl Action for StallVersions {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

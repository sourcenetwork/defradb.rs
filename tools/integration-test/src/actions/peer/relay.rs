//! Calls that can only reach their target through a relay hub, and what the
//! endpoint says of the path a connection takes. Only an embedding
//! application calls a peer, so these run under the in-process client.

use crate::actions::peer::support::failed;
use crate::client_type::ClientType;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

fn in_process(state: &State, action: &str) -> crate::Result<()> {
    match state.client_type() {
        ClientType::InProcess => Ok(()),
        client => Err(Failure::unsupported(format!(
            "{action} under {client:?}: calling a peer is an embedder API"
        ))),
    }
}

/// From now on the calls and streams to `target` name its peer ID and none of
/// its addresses, so only a relay hub both nodes name can find it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReachByPeerId {
    pub target: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ReachByPeerId {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        in_process(state, Self::name())?;
        state.node(&self.target)?;
        state.peer_id_only.insert(self.target.clone());
        Ok(json!({}))
    }
}

impl Action for ReachByPeerId {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// How the node's connection to `target` reaches it, as the node reports it
/// in the peer's details: `{"path": "direct" | "relay" | "link" | null}`, null
/// with no connection, and for a direct path the address it runs to. It reads
/// the path once, so a step that follows a completed call sees the path that
/// call took.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionPath {
    pub target: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ConnectionPath {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        in_process(state, Self::name())?;
        let address = state
            .node(&self.target)?
            .peer_info()?
            .into_iter()
            .next()
            .ok_or_else(|| {
                Failure::operation(format!("node {} has no peer address", self.target))
            })?;
        let target = defra_node::TransportPeerId::new(crate::nodes::peer_id(&address).to_owned())
            .map_err(failed)?;
        let node = state.node_on(self.common.node())?;
        let ops = node
            .p2p()
            .ok_or_else(|| Failure::operation("the node runs no P2P".to_owned()))?;
        let details = state.block_on(ops.peer_details(&target)).map_err(failed)?;
        let field = |name: &str| {
            details
                .pointer(&format!("/connection/{name}"))
                .cloned()
                .unwrap_or(Value::Null)
        };
        Ok(json!({ "path": field("path"), "remoteAddress": field("remote_address") }))
    }
}

impl Action for ConnectionPath {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

use crate::client_type::ClientType;
use crate::scenario::{identity, Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `node.getIdentity` op: the node's public key and DID.
///
/// The DID comes from the node itself, in-process from the node handle,
/// otherwise from `GET /api/v0/node/identity` (`defra client node-identity`
/// prints the same JSON). The public key comes from the seed the node was
/// started with, Go's `NodeIdentity(seed)`; the two must agree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetNodeIdentity {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl GetNodeIdentity {
    /// The answer from the DID the node reported and the seed it started with.
    /// A node reporting a DID its seed's key does not name is a bug, and the
    /// op fails rather than answer for it.
    fn answer(&self, state: &State, did: Option<&str>) -> Result<Value, Failure> {
        let node = self.common.node();
        let did = did.ok_or_else(|| Failure::operation(format!("node {node} has no identity")))?;
        let seed = state.node_identity_of(node).ok_or_else(|| {
            Failure::operation(format!(
                "node {node} has no identity seed to take a public key from"
            ))
        })?;
        let seeded = identity::node_did(seed);
        if seeded != did {
            return Err(Failure::operation(format!(
                "node {node} answers DID {did}, but its node identity {seed} names {seeded}"
            )));
        }
        Ok(json!({
            "identity": {
                "PublicKey": identity::node_public_key(seed),
                "DID": did,
            },
        }))
    }

    /// The answer read over the node's HTTP API, as the Rust HTTP client reads it.
    fn over_http(&self, state: &State) -> Result<Value, Failure> {
        let answered = state
            .http_as(self.common.node(), None, |client| async move {
                client.node_identity().await
            })?
            .map_err(|error| Failure::operation(error.to_string()))?;
        let did = answered
            .get("DID")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.answer(state, did.as_deref())
    }

    /// The answer `defra client node-identity` prints.
    fn over_cli(&self, state: &State) -> Result<Value, Failure> {
        let printed = state
            .defra_client_as_harness(self.common.node(), None, None, &["node-identity"])
            .map_err(Failure::operation)?;
        let did = printed
            .get("DID")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.answer(state, did.as_deref())
    }
}

impl Op for GetNodeIdentity {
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
        self.common.plain(Self::name())?;
        match state.client_type() {
            ClientType::InProcess => {
                let node = state.node_on(self.common.node())?;
                self.answer(state, node.node_identity_did())
            }
            ClientType::RustHttp | ClientType::GoHttp => self.over_http(state),
            ClientType::Cli => self.over_cli(state),
        }
    }
}

impl Action for GetNodeIdentity {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

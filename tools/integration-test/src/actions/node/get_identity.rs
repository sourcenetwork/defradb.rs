use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `node.getIdentity` op.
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
        self.common.client_identity(Self::name())?;
        let node = state.node_on(self.common.node())?;
        let Some(did) = node.node_identity_did() else {
            return identity(Value::Null);
        };
        let registered_public_key =
            defra_core::signing::get_identity(did).map(|identity| identity.public_key_hex.clone());
        let public_key = crypto::parse_did_key(did)
            .ok()
            .and_then(|(key_type, bytes)| crypto::public_key_from_bytes(key_type, &bytes).ok())
            .map(|public_key| hex::encode(public_key.raw()))
            .or(registered_public_key);
        identity(json!({ "PublicKey": public_key, "DID": did }))
    }
}

impl Action for GetNodeIdentity {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for GetNodeIdentity {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity_seed = action.common.client_identity(Self::name())?;
            let response = state
                .http_as(action.common.node(), identity_seed, |client| async move {
                    client.node_identity().await
                })?
                .map_err(|error| Failure::operation(error.to_string()))?;
            identity(response)
        });
    }
}

impl CliRun for GetNodeIdentity {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity_seed = action.common.client_identity(Self::name())?;
            let response = state
                .defra_client_as_harness(
                    action.common.node(),
                    None,
                    identity_seed,
                    &["node-identity"],
                )
                .map_err(Failure::operation)?;
            identity(response)
        });
    }
}

/// The scenario reads Go's action result, which names the node response.
fn identity(response: Value) -> crate::Result<Value> {
    Ok(json!({ "identity": response }))
}

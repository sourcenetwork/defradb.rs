use crate::actions::peer::support::{addresses_of, failed};
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `peer.disconnect` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisconnectPeers {
    pub targets: Vec<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for DisconnectPeers {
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
        let identity = self.common.client_identity(Self::name())?;
        let targets: Vec<&str> = self.targets.iter().map(String::as_str).collect();
        let addresses = addresses_of(state, &targets)?;
        let node = state.node_on(self.common.node())?;
        state
            .block_on(
                state
                    .scope_as(None, identity)
                    .scoped(&node)
                    .disconnect(&addresses),
            )
            .map_err(failed)?;
        Ok(json!({}))
    }
}

impl Action for DisconnectPeers {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for DisconnectPeers {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let targets: Vec<&str> = action.targets.iter().map(String::as_str).collect();
            let addresses = addresses_of(state, &targets)?;
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.disconnect(&addresses).await
                })?
                .map_err(failed)?;
            Ok(json!({}))
        });
    }
}

impl CliRun for DisconnectPeers {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let targets: Vec<&str> = action.targets.iter().map(String::as_str).collect();
            let addresses = addresses_of(state, &targets)?;
            let mut args = vec!["p2p", "disconnect"];
            args.extend(addresses.iter().map(String::as_str));
            state
                .defra_client_as_harness(action.common.node(), None, identity, &args)
                .map_err(Failure::operation)?;
            Ok(json!({}))
        });
    }
}

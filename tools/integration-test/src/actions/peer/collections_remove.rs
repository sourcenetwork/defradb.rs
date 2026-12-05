use crate::actions::peer::support::failed;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `peer.collections.remove` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteCollectionSubscription {
    pub collections: Vec<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for DeleteCollectionSubscription {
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
        let names = self.collections.clone();
        let node = state.node_on(self.common.node())?;
        state
            .block_on(
                state
                    .scope_as(None, identity)
                    .scoped(&node)
                    .delete_p2p_collections(&names),
            )
            .map_err(failed)?;
        Ok(json!({}))
    }
}

impl Action for DeleteCollectionSubscription {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for DeleteCollectionSubscription {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let names = action.collections.clone();
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.delete_p2p_collections(&names).await
                })?
                .map_err(failed)?;
            Ok(json!({}))
        });
    }
}

impl CliRun for DeleteCollectionSubscription {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let names = action.collections.join(",");
            state
                .defra_client_as_harness(
                    action.common.node(),
                    None,
                    identity,
                    &["p2p", "collection", "delete", &names],
                )
                .map_err(Failure::operation)?;
            Ok(json!({}))
        });
    }
}

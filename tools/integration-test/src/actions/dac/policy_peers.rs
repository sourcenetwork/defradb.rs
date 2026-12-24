use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `p2p.policy` op: with `policyID`, fetch that policy from every
/// connected peer, answering `{"fetched": [...]}`; without, the last policy
/// exchange with each peer, `{"status": [...]}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyPeers {
    #[serde(rename = "policyID", default, skip_serializing_if = "Option::is_none")]
    pub policy_id: Option<Text>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl PolicyPeers {
    fn answer(&self, listed: Value) -> Value {
        match self.policy_id {
            Some(_) => json!({ "fetched": listed }),
            None => json!({ "status": listed }),
        }
    }
}

impl Op for PolicyPeers {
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
        let node = state.node_on(self.common.node())?;
        let scoped = state.scope_as(None, identity);
        let scoped = scoped.scoped(&node);
        let listed = match &self.policy_id {
            Some(policy_id) => state
                .block_on(scoped.fetch_policy(policy_id.as_str()))
                .map(|fetched| serde_json::to_value(fetched).unwrap_or(Value::Null)),
            None => state
                .block_on(scoped.policy_exchange_status())
                .map(|status| serde_json::to_value(status).unwrap_or(Value::Null)),
        };
        listed
            .map(|listed| self.answer(listed))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for PolicyPeers {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for PolicyPeers {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let policy_id = action.policy_id.as_ref().map(|p| p.as_str().to_owned());
            state
                .http_as(action.common.node(), identity, |client| async move {
                    match policy_id {
                        Some(policy_id) => client.p2p_policy_fetch(&policy_id).await,
                        None => client.p2p_policy_status().await,
                    }
                })?
                .map(|listed| action.answer(listed))
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for PolicyPeers {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let policy_id = action.policy_id.as_ref().map(|p| p.as_str().to_owned());
            let mut args = vec!["p2p", "policy"];
            match &policy_id {
                Some(policy_id) => args.extend(["fetch", "--policyID", policy_id.as_str()]),
                None => args.push("status"),
            }
            state
                .defra_client_as_harness(action.common.node(), None, identity, &args)
                .map(|listed| action.answer(listed))
                .map_err(Failure::operation)
        });
    }
}

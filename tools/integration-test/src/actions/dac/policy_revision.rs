use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `dac.publishPolicyRevision` op: a new revision of a policy, signed by
/// its owner. In process the acting identity signs with its own key when the
/// node signs; otherwise, and over HTTP, the node signs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishDACPolicyRevision {
    #[serde(rename = "policyID")]
    pub policy_id: Text,
    /// The revision it follows; the current one when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<Text>,
    pub policy: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

fn revision(info: acp::PolicyRevisionInfo) -> Value {
    serde_json::to_value(info).unwrap_or(Value::Null)
}

impl Op for PublishDACPolicyRevision {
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
        let identity = self.common.acting_identity(Self::name(), state)?;
        let node = self.common.node();
        state
            .block_on(
                state
                    .scope_on(node, None, identity, None)
                    .scoped(&*state.node_on(node)?)
                    .publish_dac_policy_revision(
                        self.policy_id.as_str(),
                        self.follows.as_ref().map(Text::as_str),
                        &self.policy,
                    ),
            )
            .map(revision)
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for PublishDACPolicyRevision {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for PublishDACPolicyRevision {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let policy_id = action.policy_id.as_str().to_owned();
            let follows = action.follows.as_ref().map(|f| f.as_str().to_owned());
            let policy = action.policy.clone();
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client
                        .acp_publish_policy_revision(&policy_id, follows.as_deref(), &policy)
                        .await
                })?
                .map(revision)
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for PublishDACPolicyRevision {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let policy_id = action.policy_id.as_str().to_owned();
            let follows = action.follows.as_ref().map(|f| f.as_str().to_owned());
            let mut args = vec![
                "acp",
                "document",
                "policy",
                "publish",
                "--policyID",
                policy_id.as_str(),
            ];
            if let Some(follows) = &follows {
                args.extend(["--follows", follows.as_str()]);
            }
            args.push(action.policy.as_str());
            let identity = action.common.acting_identity(Self::name(), state)?;
            let printed = state
                .defra_client_as_harness(action.common.node(), None, identity, &args)
                .map_err(Failure::operation)?;
            serde_json::from_value(printed)
                .map(revision)
                .map_err(|e| Failure::operation(format!("the CLI printed no revision: {e}")))
        });
    }
}

/// The `dac.policyRevisions` op: every revision of a policy the node holds,
/// as `{"revisions": [...]}`, in force first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetDACPolicyRevisions {
    #[serde(rename = "policyID")]
    pub policy_id: Text,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

fn revisions(list: Vec<acp::PolicyRevisionInfo>) -> Value {
    json!({ "revisions": list })
}

impl Op for GetDACPolicyRevisions {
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
        let identity = self.common.acting_identity(Self::name(), state)?;
        state
            .block_on(
                state
                    .scope_as(None, identity)
                    .scoped(&*state.node_on(self.common.node())?)
                    .dac_policy_revisions(self.policy_id.as_str()),
            )
            .map(revisions)
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for GetDACPolicyRevisions {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for GetDACPolicyRevisions {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let policy_id = action.policy_id.as_str().to_owned();
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.acp_policy_revisions(&policy_id).await
                })?
                .map(revisions)
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for GetDACPolicyRevisions {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let policy_id = action.policy_id.as_str().to_owned();
            let args = [
                "acp",
                "document",
                "policy",
                "revisions",
                "--policyID",
                policy_id.as_str(),
            ];
            let identity = action.common.acting_identity(Self::name(), state)?;
            let printed = state
                .defra_client_as_harness(action.common.node(), None, identity, &args)
                .map_err(Failure::operation)?;
            serde_json::from_value(printed)
                .map(revisions)
                .map_err(|e| Failure::operation(format!("the CLI printed no revisions: {e}")))
        });
    }
}

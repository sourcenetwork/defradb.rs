use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `dac.bumpCollection` op: the owner of a collection with a policy moves
/// it to a later revision of its policy, or to the current one. In process
/// the acting identity signs with its own key when the node signs; otherwise,
/// and over HTTP, the node signs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BumpCollection {
    pub collection: String,
    /// The revision it moves to; the policy's current one when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Text>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

fn bumped(info: acp::CollectionBumpInfo) -> Value {
    serde_json::to_value(info).unwrap_or(Value::Null)
}

impl Op for BumpCollection {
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
                    .bump_collection(&self.collection, self.revision.as_ref().map(Text::as_str)),
            )
            .map(bumped)
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for BumpCollection {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for BumpCollection {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let collection = action.collection.clone();
            let revision = action.revision.as_ref().map(|r| r.as_str().to_owned());
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client
                        .acp_bump_collection(&collection, revision.as_deref())
                        .await
                })?
                .map(bumped)
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for BumpCollection {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |_, _| {
            Err(Failure::unsupported(
                "collection bumps through the CLI: `defra client` has no command for them",
            ))
        });
    }
}

/// The `dac.relationshipOperations` op: every operation of a policy's
/// relationship log the node holds, as `{"operations": [...]}`, in CID order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetRelationshipOperations {
    #[serde(rename = "policyID")]
    pub policy_id: Text,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

fn operations(list: Vec<acp::RelationshipOperationInfo>) -> Value {
    json!({ "operations": list })
}

impl Op for GetRelationshipOperations {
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
                    .relationship_operations(self.policy_id.as_str()),
            )
            .map(operations)
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for GetRelationshipOperations {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for GetRelationshipOperations {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let policy_id = action.policy_id.as_str().to_owned();
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.acp_relationship_operations(&policy_id).await
                })?
                .map(operations)
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for GetRelationshipOperations {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |_, _| {
            Err(Failure::unsupported(
                "relationship operations through the CLI: `defra client` has no command for them",
            ))
        });
    }
}

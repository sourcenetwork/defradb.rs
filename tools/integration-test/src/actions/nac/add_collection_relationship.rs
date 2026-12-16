use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `nac.addCollectionRelationship` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddNACCollectionRelationship {
    pub collection: String,
    pub relation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_identity_node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_identity_seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl AddNACCollectionRelationship {
    fn target(&self, state: &State) -> crate::Result<String> {
        super::target_actor(
            Self::name(),
            self.target_actor.as_deref(),
            self.target_identity_seed,
            self.target_identity_node.as_deref(),
            state,
        )
    }
}

fn result(existed: bool) -> Value {
    json!({ "existedAlready": existed })
}

impl Op for AddNACCollectionRelationship {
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
        let target = self.target(state)?;
        let node = state.node_on(self.common.node())?;
        let scope = state.scope_as_on(self.common.node(), self.txn, identity);
        state
            .block_on(async {
                scope
                    .on(&node)
                    .add_nac_collection_relationship(&self.collection, &self.relation, &target)
                    .await
            })
            .map(result)
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for AddNACCollectionRelationship {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for AddNACCollectionRelationship {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let (collection, relation, target, txn) = (
                action.collection.clone(),
                action.relation.clone(),
                action.target(state)?,
                state.txn_id(action.txn),
            );
            let printed = state
                .http_as(action.common.node(), identity, |client| async move {
                    client
                        .nac_add_collection_relationship(
                            &collection,
                            &relation,
                            &target,
                            txn.as_deref(),
                        )
                        .await
                })?
                .map_err(|e| Failure::operation(e.to_string()))?;
            printed_result(printed)
        });
    }
}

impl CliRun for AddNACCollectionRelationship {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let target = action.target(state)?;
            let args = [
                "acp",
                "collection",
                "relationship",
                "add",
                "--collection",
                action.collection.as_str(),
                "--relation",
                action.relation.as_str(),
                "--actor",
                target.as_str(),
            ];
            let printed = state
                .defra_client_as_harness(action.common.node(), action.txn, identity, &args)
                .map_err(Failure::operation)?;
            printed_result(printed)
        });
    }
}

fn printed_result(printed: Value) -> crate::Result<Value> {
    match printed.get("ExistedAlready").and_then(Value::as_bool) {
        Some(existed) => Ok(result(existed)),
        None => Err(Failure::operation(format!(
            "no ExistedAlready in {printed}"
        ))),
    }
}

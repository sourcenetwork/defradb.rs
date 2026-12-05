use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Lists the collection versions a node holds, optionally filtered.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCollections {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub get_inactive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "versionID")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "collectionID")]
    pub collection_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub filtered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for GetCollections {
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
        let (node, scope) = (
            state.node_on(self.common.node())?,
            state.scope_as(self.txn, identity),
        );
        let collections = state
            .block_on(async { scope.on(&node).get_collections(&self.selector()).await })
            .map_err(|e| Failure::operation(e.to_string()))?;
        Ok(json!({ "collections": collections }))
    }
}

impl GetCollections {
    fn selector(&self) -> schema::CollectionSelector {
        schema::CollectionSelector {
            names: self.collection_name.clone().map(|name| vec![name]),
            version_id: self.version_id.clone(),
            collection_id: self.collection_id.clone(),
            get_inactive: self.get_inactive.unwrap_or_default(),
        }
    }
}

impl Action for GetCollections {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for GetCollections {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let (txn, selector) = (state.txn_id(action.txn), action.selector());
            let collections = state
                .http_as(action.common.node(), identity, |client| async move {
                    client.get_collections(txn.as_deref(), &selector).await
                })?
                .map_err(|e| Failure::operation(e.to_string()))?;
            Ok(json!({ "collections": collections }))
        });
    }
}

impl CliRun for GetCollections {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let mut args = vec!["collection", "describe"];
            for (flag, value) in [
                ("--collection-name", &action.collection_name),
                ("--version-id", &action.version_id),
                ("--collection-id", &action.collection_id),
            ] {
                if let Some(value) = value {
                    args.extend([flag, value.as_str()]);
                }
            }
            if action.get_inactive.unwrap_or_default() {
                args.push("--get-inactive");
            }
            let output = state
                .defra_client_as_harness(action.common.node(), action.txn, identity, &args)
                .map_err(Failure::operation)?;
            let collections: Vec<schema::CollectionVersion> = serde_json::from_value(output)
                .map_err(|e| Failure::operation(format!("collection describe output: {e}")))?;
            Ok(json!({ "collections": collections }))
        });
    }
}

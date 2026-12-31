use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// The `view.refresh` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshViews {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_name: Option<String>,
    #[serde(
        default,
        rename = "collectionID",
        skip_serializing_if = "Option::is_none"
    )]
    pub collection_id: Option<Text>,
    #[serde(default, rename = "versionID", skip_serializing_if = "Option::is_none")]
    pub version_id: Option<Text>,
    #[serde(default)]
    pub get_inactive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for RefreshViews {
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
        let selector = schema::CollectionSelector {
            names: self.collection_name.clone().map(|name| vec![name]),
            collection_id: self.collection_id.as_ref().map(|id| id.as_str().to_owned()),
            version_id: self.version_id.as_ref().map(|id| id.as_str().to_owned()),
            get_inactive: self.get_inactive,
        };
        let (node, scope) = (
            state.node_on(self.common.node())?,
            state.scope_as(self.txn, identity),
        );
        state
            .block_on(async { scope.on(&node).refresh_views(selector).await })
            .map(|()| json!({}))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for RefreshViews {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for RefreshViews {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let selectors = cli::commands::client::http_client::ViewRefreshSelectors {
                name: action.collection_name.clone(),
                collection_id: action
                    .collection_id
                    .as_ref()
                    .map(|id| id.as_str().to_owned()),
                version_id: action.version_id.as_ref().map(|id| id.as_str().to_owned()),
                get_inactive: action.get_inactive,
            };
            let txn = state.txn_id(action.txn);
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.view_refresh(txn.as_deref(), &selectors).await
                })?
                .map(|()| json!({}))
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for RefreshViews {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let mut args = vec!["view", "refresh"];
            if let Some(name) = &action.collection_name {
                args.extend(["--collection-name", name.as_str()]);
            }
            if let Some(id) = &action.collection_id {
                args.extend(["--collection-id", id.as_str()]);
            }
            if let Some(id) = &action.version_id {
                args.extend(["--version-id", id.as_str()]);
            }
            if action.get_inactive {
                args.push("--get-inactive");
            }
            state
                .defra_client_as_harness(action.common.node(), action.txn, identity, &args)
                .map(|_| json!({}))
                .map_err(Failure::operation)
        });
    }
}

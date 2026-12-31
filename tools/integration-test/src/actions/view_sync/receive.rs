use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::children::{on, run_child};
use crate::actions::{
    Actions, GetCollections, PatchCollection, SetActiveCollectionVersion, SyncCollectionVersions,
};
use crate::scenario::{captures, Common, Failure, Op, Text};
use crate::test_case::State;

/// The capture the definition's version ID passes through between steps.
const VERSION: &str = "viewSync.receiveView.versionID";

/// Makes the node a view-only peer of `view`: it fetches the view's active
/// definition from the connected node `from` by collection version sync, sets
/// its `ViewStorage`, `Materialized` unless `storage` names another, since a
/// received view is stored `OnDemand` and does not sync, and activates it,
/// unless `inactive`. The node gets none of the view's source
/// collections, so a scenario that adds none of them leaves it holding the
/// view's definition alone. Answers `{"versionID": <view CID>}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiveView {
    pub from: String,
    pub view: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inactive: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ReceiveView {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, _state: &State) -> crate::Result<Value> {
        Err(Failure::unsupported(format!(
            "{} with retry or eventually",
            Self::name()
        )))
    }

    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        let identity = self.common.identity_seed;
        run_child(
            state,
            GetCollections {
                collection_name: Some(self.view.clone()),
                filtered: true,
                common: Common {
                    capture: captures([(VERSION, "/collections/0/VersionID")]),
                    ..on(&self.from, identity)
                },
                ..Default::default()
            }
            .into(),
        );
        let version = state
            .captures
            .remove(VERSION)
            .and_then(|id| id.as_str().map(str::to_owned))
            .ok_or_else(|| {
                Failure::operation(format!(
                    "node {} has no active view {}",
                    self.from, self.view
                ))
            })?;
        let node = self.common.node();
        run_child(
            state,
            SyncCollectionVersions {
                version_ids: vec![Text::from(version.as_str())],
                common: on(node, identity),
                ..Default::default()
            }
            .into(),
        );
        let storage = self.storage.as_deref().unwrap_or("Materialized");
        run_child(
            state,
            PatchCollection {
                patch: Text::from(
                    json!([{
                        "op": "replace",
                        "path": format!("/{version}/ViewStorage"),
                        "value": storage,
                    }])
                    .to_string(),
                ),
                common: on(node, identity),
                ..Default::default()
            }
            .into(),
        );
        if !self.inactive {
            let activate: Actions = SetActiveCollectionVersion {
                version_id: Text::from(version.as_str()),
                common: on(node, identity),
                ..Default::default()
            }
            .into();
            run_child(state, activate);
        }
        Ok(json!({ "versionID": version }))
    }
}

impl Action for ReceiveView {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

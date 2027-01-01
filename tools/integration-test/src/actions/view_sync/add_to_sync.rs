use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::children::{on, run_child};
use super::refusal::ViewSyncRefusal;
use crate::actions::{AddCollectionSubscription, AddReplicator};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Adds `view` to the node's P2P collections, or with `replicator` to the
/// collections the node replicates to that node, and expects it taken or,
/// with `expectedRefusal`, refused with that refusal's text
/// (`defra.view.sync.eligibility.*`, `defra.view.sync.on_demand`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddViewToSync {
    pub view: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replicator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_refusal: Option<ViewSyncRefusal>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for AddViewToSync {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &Value::Null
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
        let common = on(self.common.node(), self.common.identity_seed);
        let collections = vec![self.view.clone()];
        let expected_error = self.expected_refusal.as_ref().map(|r| r.text(&self.view));
        let step = match &self.replicator {
            None => AddCollectionSubscription {
                collections,
                expected_error,
                common,
                ..Default::default()
            }
            .into(),
            Some(target) => AddReplicator {
                target: target.clone(),
                collections,
                expected_error,
                common,
                ..Default::default()
            }
            .into(),
        };
        run_child(state, step);
        Ok(json!({}))
    }
}

impl Action for AddViewToSync {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

use super::refusal::ViewPushRefusal;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Waits until the node's direct push of a version of `view` to node
/// `receiver` was refused with `reason`, and the node's counter
/// `defradb.view.push.refused` for `view` and `reason` reads `count`
/// (`defra.view.sync.push.refusal`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectViewPushRefused {
    pub view: String,
    pub receiver: String,
    pub reason: ViewPushRefusal,
    pub count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_millis: Option<u64>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ExpectViewPushRefused {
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
            "view push refusals ({} of view {} to {}) and the counter defradb.view.push.refused: \
             not supported by this node yet",
            self.reason.name(),
            self.view,
            self.receiver
        )))
    }
}

impl Action for ExpectViewPushRefused {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

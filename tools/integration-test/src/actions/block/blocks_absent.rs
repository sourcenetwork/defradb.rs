use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use super::held;
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// Checks once that the node's P2P blockstore holds none of `cids`, merged or not.
// A read can hide a stored block. Run it only once something shows sync caught up.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlocksAbsent {
    pub cids: Vec<Text>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for BlocksAbsent {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let held = held::<Self>(&self.common, &self.cids, state)?;
        let found: Vec<&str> = self
            .cids
            .iter()
            .zip(held)
            .filter(|(_, held)| *held)
            .map(|(cid, _)| cid.as_str())
            .collect();
        if found.is_empty() {
            return Ok(json!({}));
        }
        Err(Failure::operation(format!(
            "{}: the node holds blocks it should not: {}",
            Self::name(),
            found.join(", ")
        )))
    }
}

impl Action for BlocksAbsent {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

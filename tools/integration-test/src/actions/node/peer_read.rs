//! Action on a node started with `peerRead`: replaces the list of field values
//! whose documents its peer-read validator lets a peer receive.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Replaces the values a node's peer-read validator allows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPeerReadValues {
    pub values: Vec<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for SetPeerReadValues {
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
        let validator = state.peer_read(self.common.node()).ok_or_else(|| {
            Failure::operation(format!(
                "node {} was not started with peerRead",
                self.common.node()
            ))
        })?;
        validator.set_allowed(self.values.clone());
        Ok(json!({}))
    }
}

impl Action for SetPeerReadValues {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

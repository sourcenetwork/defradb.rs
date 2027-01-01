use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

/// The `schema.awaitPatch` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Await {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for Await {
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
        let Some(outcome) = state.pending_patch.current() else {
            return Err(Failure::operation("no async patch to await".to_owned()));
        };
        if !state.pending_patch.wait() {
            return Err(Failure::operation(
                "the async patch did not finish within 60 s".to_owned(),
            ));
        }
        state.pending_patch.mark_awaited();
        match outcome.get().expect("the patch's result") {
            Ok(value) => Ok(value.clone()),
            Err(message) => Err(Failure::operation(message.clone())),
        }
    }
}

impl Action for Await {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

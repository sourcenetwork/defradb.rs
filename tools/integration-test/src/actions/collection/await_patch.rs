use crate::clients::HttpRun;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

/// How long an `Await` waits for the patch before it fails.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// How long an `Await` sleeps between looks at the patch's result.
const POLL: std::time::Duration = std::time::Duration::from_millis(10);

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
        let Some(outcome) = state.pending_patch.take() else {
            return Err(Failure::operation("no async patch to await".to_owned()));
        };
        let deadline = std::time::Instant::now() + TIMEOUT;
        while outcome.get().is_none() {
            if std::time::Instant::now() >= deadline {
                return Err(Failure::operation(
                    "the async patch did not finish within 60 s".to_owned(),
                ));
            }
            std::thread::sleep(POLL);
        }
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

impl HttpRun for Await {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| action.run(state));
    }
}

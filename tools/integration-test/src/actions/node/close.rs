use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Stops a node; with `keep_data` its data stays for a later `Start`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Close {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_data: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for Close {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run_mut(&self, state: &mut State) -> crate::Result<Value> {
        self.common.plain(Self::name())?;
        if state.vera_name.as_deref() == Some(self.common.node()) {
            let vera = state.vera.as_ref().expect("a named shared Vera node");
            state.block_on(vera.stop()).map_err(Failure::operation)?;
            return Ok(json!({}));
        }
        let node = state.node(self.common.node())?;
        if let Some(context) = &node.stream_context {
            // Keep the node alive so StopOnDrop cannot mask a missed shutdown flag.
            let held = context.node().ok_or_else(|| {
                Failure::operation("stream context unavailable before shutdown".to_string())
            })?;
            state.stop_node(self.common.node(), self.keep_data);
            let response = state.block_on(held.execute("query { __typename }"));
            return Ok(json!({
                "contextUpgrades": context.node().is_some(),
                "heldShutdown": held.is_shutdown(),
                "heldData": response.data,
                "heldError": response.errors.first().map(|error| error.message.as_str()),
            }));
        }
        drop(node);
        state.stop_node(self.common.node(), self.keep_data);
        Ok(json!({}))
    }
}

impl Action for Close {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

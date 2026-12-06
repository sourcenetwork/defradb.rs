use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

/// The `node.getIdentity` op.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetNodeIdentity {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for GetNodeIdentity {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    /// `GET /node/identity` on a node with a URL, answered under `identity`
    /// as Go's test framework records it.
    fn run(&self, state: &State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let name = self.common.node();
        if state.node(name)?.url.is_none() {
            return Err(Failure::unsupported(Self::name()));
        }
        let identity = state
            .http_as(
                name,
                None,
                |client| async move { client.node_identity().await },
            )?
            .map_err(|e| Failure::operation(e.to_string()))?;
        Ok(serde_json::json!({ "identity": identity }))
    }
}

impl Action for GetNodeIdentity {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

use crate::client_type::ClientType;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Reads how many chunks of a collection still wait for their vectors.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingStatus {
    pub collection: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for EmbeddingStatus {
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
        let identity = self.common.acting_identity(Self::name(), state)?;
        state
            .block_on(
                state
                    .scope_as(None, identity)
                    .scoped(&*state.node_on(self.common.node())?)
                    .embedding_status(&self.collection),
            )
            .map(|status| json!(status))
            .map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Action for EmbeddingStatus {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for EmbeddingStatus {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            if state.client_type() == ClientType::GoHttp {
                return Err(Failure::unsupported("Go has no embedding status"));
            }
            let identity = action.common.acting_identity(Self::name(), state)?;
            let collection = action.collection.clone();
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client.collection_embeddings(&collection).await
                })?
                .map(|status| json!(status))
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

impl CliRun for EmbeddingStatus {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.acting_identity(Self::name(), state)?;
            let args = [
                "collection",
                "--collection-name",
                &action.collection,
                "embeddings",
            ];
            state
                .defra_client_as(action.common.node(), None, identity, &args)
                .map_err(|e| Failure::operation(e.to_string()))
        });
    }
}

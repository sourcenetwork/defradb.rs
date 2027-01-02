//! Removing the `Blob` pieces no stored version names (`defra.piece.gc`).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::{network_edge, ClientType};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Runs `POST /api/v0/pieces/gc`. The answer is `{"removed", "freed"}`, `freed`
/// being whether any byte was: how many depends on how the store lays pieces out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PieceGc {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl PieceGc {
    fn run_http(&self, state: &State) -> Result<Value, Failure> {
        let base = state.url_on(self.common.node())?;
        let edge = network_edge();
        state
            .block_on(edge.clone().spawn(async move {
                let client = net::http::Client::new(edge);
                let response = client
                    .post(format!("{base}/api/v0/pieces/gc"))
                    .send()
                    .await
                    .map_err(|error| error.to_string())?;
                let bytes = response.bytes().await.map_err(|error| error.to_string())?;
                let body: Value =
                    serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
                if let Some(error) = body["error"].as_str() {
                    return Err(error.to_owned());
                }
                let freed = body["freed"]
                    .as_u64()
                    .ok_or("no freed bytes in the answer")?;
                Ok(json!({ "removed": body["removed"], "freed": freed > 0 }))
            }))
            .expect("run on the network edge")
            .map_err(Failure::operation)
    }
}

impl Op for PieceGc {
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
        match state.client_type() {
            ClientType::RustHttp => self.run_http(state),
            client => Err(Failure::unsupported(format!("piece gc under {client:?}"))),
        }
    }
}

impl Action for PieceGc {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

use crate::client_type::{network_edge, ClientType};
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{identity::private_key_hex, Common, Failure, Op};
use crate::test_case::State;

/// Inspect the storage of the running node.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl StorageStats {
    fn versions(&self) -> Result<bool, Failure> {
        self.versions
            .as_deref()
            .unwrap_or("false")
            .parse()
            .map_err(|_| Failure::operation("versions must be true or false".into()))
    }

    fn fetch(&self, state: &State) -> Result<Value, Failure> {
        if state.client_type() == ClientType::GoHttp {
            return Err(Failure::unsupported(
                "storage stats is a Rust node operation",
            ));
        }
        let base = state.url_on(self.common.node())?;
        let mut url = format!("{base}/api/v0/storage/stats");
        if let Some(versions) = &self.versions {
            url.push_str("?versions=");
            url.push_str(versions);
        }
        let identity = self.common.client_identity(Self::name())?;
        let token = identity.map(|seed| {
            cli::commands::client::generate_auth_token(&private_key_hex(seed), &base)
                .expect("a token for a test identity")
        });
        let txn = state.txn_id(self.txn);
        let edge = network_edge();
        let (status, body) = state
            .block_on(edge.clone().spawn(async move {
                let client = net::http::Client::new(edge);
                let mut request = client.get(&url);
                if let Some(txn) = txn {
                    request = request.header("x-defradb-tx", txn);
                }
                if let Some(token) = token {
                    request = request.bearer_auth(&token);
                }
                let response = request.send().await.map_err(|error| error.to_string())?;
                let status = response.status().as_u16();
                let body = response
                    .json::<Value>()
                    .await
                    .map_err(|error| error.to_string())?;
                Ok::<_, String>((status, body))
            }))
            .expect("run on the network edge")
            .map_err(Failure::operation)?;
        let refusal = if self.versions().is_err() { 400 } else { 401 };
        match status {
            200 => Ok(body),
            status if status == refusal => Err(Failure::operation(
                body["error"].as_str().unwrap_or_default().to_owned(),
            )),
            _ => Err(Failure::operation(format!(
                "unexpected HTTP status {status}"
            ))),
        }
    }
}

impl Op for StorageStats {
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
        let identity = self.common.client_identity(Self::name())?;
        let context = state.context_as(self.txn, identity);
        let node = state.node_on(self.common.node())?;
        let report = state
            .block_on(node.database().storage_stats_as(&context, self.versions()?))
            .map_err(|error| Failure::operation(error.to_string()))?;
        serde_json::to_value(report).map_err(|error| Failure::operation(error.to_string()))
    }
}

impl Action for StorageStats {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for StorageStats {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, Self::fetch);
    }
}

impl CliRun for StorageStats {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.common.client_identity(Self::name())?;
            let args = if action.versions()? {
                &["storage", "stats", "--versions"][..]
            } else {
                &["storage", "stats"][..]
            };
            state
                .defra_client_as(action.common.node(), action.txn, identity, args)
                .map_err(Failure::operation)
        });
    }
}

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

use crate::client_type::{network_edge, ClientType};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Reads the running node's logical storage report.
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
    fn fetch(&self, state: &State, identity: Option<u64>) -> Result<Value, Failure> {
        let base = state.url_on(self.common.node())?;
        let mut url = format!("{base}/api/v1/storage/stats");
        if let Some(versions) = &self.versions {
            url.push_str(&format!("?versions={versions}"));
        }
        let token = identity
            .map(|seed| {
                let key = crate::scenario::identity::private_key_hex(seed);
                cli::commands::client::generate_auth_token(&key, &base)
            })
            .transpose()
            .map_err(|error| Failure::operation(error.to_string()))?;
        let txn = state.txn_id(self.txn);
        let edge = network_edge();
        let (status, body) = state
            .block_on(edge.clone().spawn(async move {
                let client = net::http::Client::new(edge);
                let mut request = client.get(&url);
                if let Some(token) = token {
                    request = request.header("Authorization", format!("Bearer {token}"));
                }
                if let Some(txn) = txn {
                    request = request.header("x-defradb-tx", txn);
                }
                let response = request.send().await?;
                let status = response.status();
                let body = response.json::<Value>().await?;
                Ok::<_, net::Error>((status, body))
            }))
            .expect("run on the network edge")
            .map_err(|error| Failure::operation(error.to_string()))?;
        if status.is_success() {
            Ok(body)
        } else {
            let message = body["error"].as_str().unwrap_or_default();
            Err(Failure::operation(format!("{status}: {message}")))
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
        let mut report = match state.client_type() {
            ClientType::InProcess if self.txn.is_none() && identity.is_none() => {
                let node = state.node_on(self.common.node())?;
                let report = state
                    .block_on(
                        node.database()
                            .storage_stats(self.versions.as_deref() == Some("true")),
                    )
                    .map_err(|error| Failure::operation(error.to_string()))?;
                serde_json::to_value(report)
                    .map_err(|error| Failure::operation(error.to_string()))?
            }
            ClientType::RustHttp => self.fetch(state, identity)?,
            ClientType::Cli => {
                let args: &[&str] = match self.versions.as_deref() {
                    Some("true") => &["storage", "stats", "--versions"],
                    None | Some("false") => &["storage", "stats"],
                    Some(_) => return Err(Failure::unsupported("malformed versions under CLI")),
                };
                state
                    .defra_client_as_harness(self.common.node(), self.txn, identity, args)
                    .map_err(Failure::operation)?
            }
            client => {
                return Err(Failure::unsupported(format!(
                    "storage stats under {client:?}"
                )))
            }
        };
        // Collection IDs are content-addressed. Keep them in the result while
        // making it possible to match a collection without hard-coding its CID.
        let collections = report
            .get_mut("collections")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| Failure::operation("storage report has no collections map".into()))?;
        let collections = std::mem::take(collections)
            .into_iter()
            .map(|(id, mut collection)| {
                collection["id"] = Value::String(id);
                collection
            })
            .collect::<Vec<_>>();
        report["collections"] = Value::Array(collections);
        Ok(report)
    }
}

impl Action for StorageStats {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

/// Past anything a sweep takes to merge a test's backlog.
const MERGE_DEADLINE: Duration = Duration::from_secs(120);
/// A merge landing signals nothing, so the backlog is read again this often.
const MERGE_POLL: Duration = Duration::from_millis(20);

/// Reads the node's storage report until no vector is pending a merge, as the
/// node's periodic vector index sweep takes them into its graphs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AwaitVectorMerge {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for AwaitVectorMerge {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        None
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        let stats = StorageStats {
            common: self.common.clone(),
            ..Default::default()
        };
        let end = Instant::now() + MERGE_DEADLINE;
        loop {
            let report = stats.run(state)?;
            let pending = report["collections"].as_array().is_none_or(|collections| {
                collections
                    .iter()
                    .any(|collection| !collection["datastore_by_kind"]["vector_pending"].is_null())
            });
            if !pending {
                return Ok(report);
            }
            if Instant::now() >= end {
                return Err(Failure::operation(format!(
                    "a vector backlog never merged: {report}"
                )));
            }
            std::thread::sleep(MERGE_POLL);
        }
    }
}

impl Action for AwaitVectorMerge {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

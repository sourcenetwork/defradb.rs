use std::time::Duration;

use net::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

use crate::client_type::network_edge;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// How long a node has to answer its options, from connecting to the end
/// of the body: the HTTP client sets no limit of its own.
const OPTIONS_TIMEOUT: Duration = Duration::from_secs(10);

/// `GET url` over the network edge, failing once `limit` passes before the
/// response body ends.
fn get(url: String, limit: Duration) -> Result<(StatusCode, Vec<u8>), String> {
    let edge = network_edge();
    workers::block_on(edge.clone().spawn(async move {
        let response = net::http::Client::new(edge)
            .get(&url)
            .timeout(limit)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = response.status();
        let body = response.bytes().await.map_err(|e| e.to_string())?;
        Ok::<_, String>((status, Vec::from(body)))
    }))
    .expect("run on a worker")
    .expect("run on the network edge")
}

/// The `node.options` op: `GET /api/v0/node/options` from the node, which
/// answers the node's options with its secrets redacted. It answers the
/// response's JSON body.
///
/// The options are an HTTP route with no client call, CLI command or
/// in-process API, so the in-process client reports `unsupported`; the CLI
/// client reads them from the API, as the HTTP one does.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeOptions {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl NodeOptions {
    /// Fetches the options over the node's HTTP API; a status other than 200
    /// fails with the body the node answered.
    fn fetch(&self, state: &State) -> Result<Value, Failure> {
        self.common.plain(Self::name())?;
        let url = format!("{}/api/v0/node/options", state.url_on(self.common.node())?);
        let (status, body) = get(url, OPTIONS_TIMEOUT).map_err(Failure::operation)?;
        if !status.is_success() {
            return Err(Failure::operation(format!(
                "{status}: {}",
                String::from_utf8_lossy(&body)
            )));
        }
        serde_json::from_slice(&body).map_err(|e| {
            Failure::operation(format!(
                "the options are not JSON ({e}): {}",
                String::from_utf8_lossy(&body)
            ))
        })
    }
}

impl Op for NodeOptions {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }
}

impl Action for NodeOptions {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for NodeOptions {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, Self::fetch);
    }
}

impl CliRun for NodeOptions {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, Self::fetch);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    /// A node that takes the options request and never answers fails it
    /// once its limit passes, rather than holding the action forever.
    #[test]
    fn a_node_that_never_answers_fails_the_options_request() {
        // The kernel completes the connection into the backlog; nothing
        // ever accepts or answers it.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/api/v0/node/options",
            listener.local_addr().unwrap()
        );
        let (tell, told) = kovan_channel::bounded(1);
        std::thread::spawn(move || {
            tell.send(super::get(url, Duration::from_millis(200)));
        });
        match told.recv_deadline(Instant::now() + Duration::from_secs(10)) {
            kovan_channel::RecvDeadline::Msg(answer) => assert!(answer.is_err(), "{answer:?}"),
            _ => panic!("the options request outlived its limit"),
        }
        drop(listener);
    }
}

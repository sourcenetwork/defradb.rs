use axum::extract::{Query, State as AxumState};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::{network_edge, ClientType};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// The most of a response body the in-process client reads.
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// The `http.graphqlGet` op: a GraphQL request sent as
/// `GET /api/v0/graphql?query=…&operationName=…`. It answers
/// `{status, body}`, the response's status and JSON body, whatever the
/// status.
///
/// The HTTP clients and the CLI send it to the node's HTTP API (the CLI has no
/// command for it, Go's neither). The in-process client has no socket, so it
/// asks the handler the route runs, over the node's own executor.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphqlGet {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_name: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl GraphqlGet {
    fn params(&self) -> Vec<(&'static str, String)> {
        let mut params = vec![("query", self.query.clone())];
        if let Some(name) = &self.operation_name {
            params.push(("operationName", name.clone()));
        }
        params
    }

    fn fetch(&self, state: &State) -> Result<Value, Failure> {
        let url = format!("{}/api/v0/graphql", state.url_on(self.common.node())?);
        let params = self.params();
        let edge = network_edge();
        let (status, body) = state
            .block_on(edge.clone().spawn(async move {
                let response = net::http::Client::new(edge)
                    .get(&url)
                    .query(&params)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let status = response.status();
                let body = response.bytes().await.map_err(|e| e.to_string())?;
                Ok::<_, String>((status, body))
            }))
            .expect("run on the network edge")
            .map_err(Failure::operation)?;
        answer(status, &body)
    }

    fn handle(&self, state: &State) -> Result<Value, Failure> {
        let node = state.node_on(self.common.node())?;
        let app = defra_http::AppStateBuilder::new(node.runner().clone(), network_edge()).build();
        let params = defra_http::handlers::GraphqlQueryParams {
            query: self.query.clone(),
            operation_name: self.operation_name.clone(),
            variables: None,
        };
        let response = state.block_on(async {
            defra_http::handlers::graphql_get(
                AxumState(app),
                defra_http::ExtractIdentity::anonymous(),
                Query(params),
            )
            .await
            .into_response()
        });
        let (parts, body) = response.into_parts();
        let body = state
            .block_on(axum::body::to_bytes(body, MAX_BODY_BYTES))
            .map_err(|e| Failure::operation(e.to_string()))?;
        answer(parts.status, &body)
    }
}

/// What the op answers for one response.
fn answer(status: StatusCode, body: &[u8]) -> Result<Value, Failure> {
    let body = serde_json::from_slice::<Value>(body).map_err(|e| {
        Failure::operation(format!(
            "the body is not JSON ({e}): {}",
            String::from_utf8_lossy(body)
        ))
    })?;
    Ok(json!({ "status": status.as_u16(), "body": body }))
}

impl Op for GraphqlGet {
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
        match state.client_type() {
            ClientType::InProcess => self.handle(state),
            ClientType::RustHttp | ClientType::GoHttp | ClientType::Cli => self.fetch(state),
        }
    }
}

impl Action for GraphqlGet {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

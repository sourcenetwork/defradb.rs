//! A read of a `Blob` value whole or by range over HTTP (`defra.blob.range`).

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::{network_edge, ClientType};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// Reads `GET /api/v0/collections/<collection>/document/<docID>/blob/<field>`
/// with an optional `Range` header and `version` query parameter. The answer
/// is `{"status", "contentRange", "contentLength", "bytes" (base64) or "error"}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobGet {
    pub collection: String,
    #[serde(rename = "docID")]
    pub doc_id: Text,
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<Text>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

/// The bearer token of `identity`, absent for the ambient identity.
fn token(base: &str, identity: Option<u64>) -> Result<Option<String>, Failure> {
    identity
        .map(|seed| {
            let key = crate::scenario::identity::private_key_hex(seed);
            cli::commands::client::generate_auth_token(&key, base)
        })
        .transpose()
        .map_err(|error| Failure::operation(error.to_string()))
}

/// The answer as the action states it: the head headers that place the bytes
/// and the bytes in base64, or the `error` a refusal carries.
fn answer(
    status: u16,
    content_range: Option<&str>,
    content_length: Option<&str>,
    body: &[u8],
) -> Value {
    let mut answer = serde_json::Map::new();
    answer.insert("status".into(), json!(status));
    if let Some(content_range) = content_range {
        answer.insert("contentRange".into(), json!(content_range));
    }
    if let Some(content_length) = content_length {
        answer.insert("contentLength".into(), json!(content_length));
    }
    let parsed: Option<Value> = serde_json::from_slice(body).ok();
    match parsed.as_ref().and_then(|value| value["error"].as_str()) {
        Some(error) if status >= 400 => {
            answer.insert("error".into(), json!(error));
        }
        // A refusal that is not the JSON error envelope: keep its text.
        _ if status >= 400 && !body.is_empty() => {
            answer.insert(
                "error".into(),
                json!(String::from_utf8_lossy(body).into_owned()),
            );
        }
        _ => {
            answer.insert(
                "bytes".into(),
                json!(base64::engine::general_purpose::STANDARD.encode(body)),
            );
        }
    }
    Value::Object(answer)
}

impl BlobGet {
    fn run_http(&self, state: &State) -> Result<Value, Failure> {
        let base = state.url_on(self.common.node())?;
        let identity = self.common.client_identity(Self::name())?;
        let authorization = token(&base, identity)?;
        let collection = self.collection.clone();
        let doc_id = self.doc_id.as_str().to_owned();
        let field = self.field.clone();
        let range = self.range.clone();
        let version = self.version.as_ref().map(Text::as_str).map(str::to_owned);
        let edge = network_edge();
        state
            .block_on(edge.clone().spawn(async move {
                let client = net::http::Client::new(edge);
                let mut url = format!(
                    "{base}/api/v0/collections/{collection}/document/{doc_id}/blob/{field}"
                );
                if let Some(version) = version.as_deref() {
                    url.push_str(&format!("?version={version}"));
                }
                let mut request = client.get(&url);
                if let Some(range) = range.as_deref() {
                    request = request.header("Range", range);
                }
                if let Some(token) = authorization.as_deref() {
                    request = request.header("Authorization", format!("Bearer {token}"));
                }
                let response = request.send().await.map_err(|error| error.to_string())?;
                let status = response.status().as_u16();
                let headers = response.headers().clone();
                let bytes = response.bytes().await.map_err(|error| error.to_string())?;
                let header = |name: &str| {
                    headers
                        .get(name)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned)
                };
                Ok(answer(
                    status,
                    header("content-range").as_deref(),
                    header("content-length").as_deref(),
                    &bytes,
                ))
            }))
            .expect("run on the network edge")
            .map_err(Failure::operation)
    }
}

impl Op for BlobGet {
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
            client => Err(Failure::unsupported(format!("blob read under {client:?}"))),
        }
    }
}

impl Action for BlobGet {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

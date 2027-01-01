//! An edit of a part of a `Blob` value over HTTP (`defra.blob.upload.edit`).

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::{network_edge, ClientType};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// Changes a part of a `Blob` value with
/// `POST /api/v0/collections/<collection>/document/<docID>/blob/<field>/edit`.
/// The answer is `{"status", "body"}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobEdit {
    pub collection: String,
    #[serde(rename = "docID")]
    pub doc_id: Text,
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<u64>,
    /// The new bytes, in base64.
    pub bytes: String,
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

impl BlobEdit {
    fn run_http(&self, state: &State) -> Result<Value, Failure> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&self.bytes)
            .map_err(|error| Failure::operation(format!("edit bytes: {error}")))?;
        let base = state.url_on(self.common.node())?;
        let identity = self.common.client_identity(Self::name())?;
        let authorization = token(&base, identity)?;
        let collection = self.collection.clone();
        let doc_id = self.doc_id.as_str().to_owned();
        let field = self.field.clone();
        let version = self.version.as_ref().map(Text::as_str).map(str::to_owned);
        let mut parameters = Vec::new();
        if let Some(at) = self.at {
            parameters.push(format!("at={at}"));
        }
        if let Some(resume) = self.resume {
            parameters.push(format!("resume={resume}"));
        }
        if let Some(version) = version.as_deref() {
            parameters.push(format!("version={version}"));
        }
        let query = if parameters.is_empty() {
            String::new()
        } else {
            format!("?{}", parameters.join("&"))
        };
        let edge = network_edge();
        state
            .block_on(edge.clone().spawn(async move {
                let client = net::http::Client::new(edge);
                let url = format!(
                    "{base}/api/v0/collections/{collection}/document/{doc_id}/blob/{field}/edit{query}"
                );
                let mut request = client.post(&url).body(bytes);
                if let Some(token) = authorization.as_deref() {
                    request = request.header("Authorization", format!("Bearer {token}"));
                }
                let response = request.send().await.map_err(|error| error.to_string())?;
                let status = response.status().as_u16();
                let bytes = response.bytes().await.map_err(|error| error.to_string())?;
                let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                    Value::String(String::from_utf8_lossy(&bytes).into_owned())
                });
                Ok(json!({ "status": status, "body": body }))
            }))
            .expect("run on the network edge")
            .map_err(Failure::operation)
    }
}

impl Op for BlobEdit {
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
            client => Err(Failure::unsupported(format!("blob edit under {client:?}"))),
        }
    }
}

impl Action for BlobEdit {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

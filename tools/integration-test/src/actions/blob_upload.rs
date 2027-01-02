//! Uploads of `Blob` values in parts over HTTP (`defra.blob.upload`).

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::{network_edge, ClientType};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// Begins an upload of a `Blob` value over HTTP and runs `steps` on it. The
/// answer is one `{"status", "body"}` per request, the begin first, with the
/// upload's ID written as `<id>`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobUpload {
    pub collection: String,
    pub field: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<UploadStep>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UploadStep {
    /// Bytes `first` to `last` of the value, `bytes` in base64.
    Part {
        first: u64,
        last: u64,
        bytes: String,
    },
    /// Asks how far the upload got, as the identity of `identity_seed` if given.
    Progress {
        identity_seed: Option<u64>,
    },
    /// Removes the pieces nothing uses, while the upload is open.
    Sweep,
    Commit,
    Abort,
}

/// A step whose part's bytes are decoded.
enum Sent {
    Part {
        first: u64,
        last: u64,
        bytes: Vec<u8>,
    },
    Progress,
    Sweep,
    Commit,
    Abort,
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

/// The body of an answer: `null` when empty, JSON otherwise, or the raw text.
fn body_of(bytes: &[u8]) -> Value {
    if bytes.is_empty() {
        return Value::Null;
    }
    serde_json::from_slice(bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(bytes).into_owned()))
}

/// The answer as the action states it, with `upload` written `<id>` in its text.
fn entry(status: u16, body: &Value, upload: &str) -> Value {
    let text = body.to_string();
    let body = if upload.is_empty() {
        body.clone()
    } else {
        let text = text.replace(upload, "<id>");
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    };
    json!({ "status": status, "body": body })
}

impl BlobUpload {
    fn run_http(&self, state: &State) -> Result<Value, Failure> {
        let base = state.url_on(self.common.node())?;
        let identity = self.common.client_identity(Self::name())?;
        let authorization = token(&base, identity)?;
        let mut sent = Vec::with_capacity(self.steps.len());
        let mut tokens = Vec::with_capacity(self.steps.len());
        for step in &self.steps {
            let (step, seed) = match step {
                UploadStep::Part { first, last, bytes } => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(bytes)
                        .map_err(|error| Failure::operation(format!("part bytes: {error}")))?;
                    (
                        Sent::Part {
                            first: *first,
                            last: *last,
                            bytes,
                        },
                        identity,
                    )
                }
                UploadStep::Progress { identity_seed } => {
                    (Sent::Progress, identity_seed.or(identity))
                }
                UploadStep::Sweep => (Sent::Sweep, identity),
                UploadStep::Commit => (Sent::Commit, identity),
                UploadStep::Abort => (Sent::Abort, identity),
            };
            tokens.push(token(&base, seed)?);
            sent.push(step);
        }
        let begin = json!({
            "collection": self.collection,
            "field": self.field,
            "size": self.size,
        });
        let edge = network_edge();
        state
            .block_on(edge.clone().spawn(async move {
                let client = net::http::Client::new(edge);
                let url = format!("{base}/api/v0/blobs");
                let mut request = client.post(&url).json(&begin);
                if let Some(token) = authorization.as_deref() {
                    request = request.header("Authorization", format!("Bearer {token}"));
                }
                let response = request.send().await.map_err(|error| error.to_string())?;
                let status = response.status().as_u16();
                let bytes = response.bytes().await.map_err(|error| error.to_string())?;
                let body = body_of(&bytes);
                let mut answers = Vec::with_capacity(1 + sent.len());
                let upload = match status {
                    200..=299 => body["upload"]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "the begin answered no upload ID".to_owned())?,
                    _ => {
                        // A refused begin runs none of the steps.
                        answers.push(entry(status, &body, ""));
                        return Ok(Value::Array(answers));
                    }
                };
                answers.push(entry(status, &body, &upload));
                let upload_url = format!("{base}/api/v0/blobs/{upload}");
                for (step, token) in sent.into_iter().zip(tokens) {
                    let mut request = match step {
                        Sent::Part { first, last, bytes } => client
                            .patch(&upload_url)
                            .header("Content-Range", format!("bytes {first}-{last}/*"))
                            .body(bytes),
                        Sent::Progress => client.get(&upload_url),
                        Sent::Sweep => client.post(format!("{base}/api/v0/pieces/gc")),
                        Sent::Commit => client.post(format!("{upload_url}/commit")),
                        Sent::Abort => client.delete(&upload_url),
                    };
                    if let Some(token) = token.as_deref() {
                        request = request.header("Authorization", format!("Bearer {token}"));
                    }
                    let response = request.send().await.map_err(|error| error.to_string())?;
                    let status = response.status().as_u16();
                    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
                    answers.push(entry(status, &body_of(&bytes), &upload));
                }
                Ok(Value::Array(answers))
            }))
            .expect("run on the network edge")
            .map_err(Failure::operation)
    }
}

impl Op for BlobUpload {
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
            client => Err(Failure::unsupported(format!(
                "blob upload under {client:?}"
            ))),
        }
    }
}

impl Action for BlobUpload {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

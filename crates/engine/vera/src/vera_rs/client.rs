use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use alloy_primitives::{Bytes, B256};
use defra_core::thread_bounds::MaybeBoxFuture;
use serde::de::DeserializeOwned;
use vera_domain::{ConsensusPublicKey, NativeTx, ReceiptResponse, RECEIPT_RESPONSE_BYTES};

use super::transport::RpcTransport;

use net::http as http_client;

pub struct VeraRsClient {
    transport: Arc<dyn RpcTransport>,
}

/// JSON-RPC over HTTP to the node at `url`.
pub(super) struct HttpTransport {
    url: String,
    http: http_client::Client,
    next_id: AtomicU64,
}

impl HttpTransport {
    pub(super) fn new(
        url: String,
        request_timeout: Duration,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        let http = http_client::Client::builder(edge.clone());
        Ok(Self {
            url,
            http: http
                .timeout(request_timeout)
                .build()
                .map_err(ClientError::from)?,
            next_id: AtomicU64::new(1),
        })
    }

    async fn post(
        &self,
        method: &str,
        params: serde_json::Value,
        maximum: usize,
    ) -> crate::Result<serde_json::Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut response = self
            .http
            .post(&self.url)
            .json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id, "method": method, "params": params,
            }))
            .send()
            .await
            .map_err(ClientError::from)?
            .error_for_status()
            .map_err(ClientError::from)?;
        if response
            .content_length()
            .is_some_and(|size| size > maximum as u64)
        {
            return Err(ClientError::InvalidResponse("response exceeds byte limit").into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(ClientError::from)? {
            if chunk.len() > maximum - bytes.len() {
                return Err(ClientError::InvalidResponse("response exceeds byte limit").into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(ClientError::from)?;
        if value["jsonrpc"] != "2.0" || value["id"].as_u64() != Some(id) {
            return Err(
                ClientError::InvalidResponse("request ID or protocol version mismatch").into(),
            );
        }
        if let Some(error) = value.get("error") {
            return Err(node_error(error).into());
        }
        Ok(value
            .get_mut("result")
            .ok_or(ClientError::InvalidResponse("missing result"))?
            .take())
    }
}

/// The node's JSON-RPC `error` object as the client tells it. A node that
/// follows its deployment as a backup refuses a submission with `-32002` and
/// data `{"retryable": true, "role": "backup"}` (vera.rs
/// `TxSubmitError::Backup`): the deployment's active device takes it, not
/// this node, until a switch makes this node active. It is a
/// [`ClientError::Standby`] that asking the same node again soon does not
/// change, as the embedded transport tells the same refusal. Every other
/// error keeps its code.
fn node_error(error: &serde_json::Value) -> ClientError {
    let code = error["code"].as_i64().unwrap_or(0);
    let message = error["message"]
        .as_str()
        .unwrap_or("unspecified error")
        .to_owned();
    let data = &error["data"];
    if code == -32002 && data["retryable"] == true && data["role"] == "backup" {
        return ClientError::Standby {
            retryable: false,
            message: format!("the Vera node is a backup and takes no submission: {message}"),
        };
    }
    ClientError::Rpc { code, message }
}

impl RpcTransport for HttpTransport {
    fn call<'request>(
        &'request self,
        method: &'request str,
        params: serde_json::Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'request, crate::Result<serde_json::Value>> {
        Box::pin(self.post(method, params, max_bytes))
    }
}

impl VeraRsClient {
    /// A client of the node at `url` whose connections run on `edge`.
    pub fn new(url: String, request_timeout: Duration, edge: &edge::Edge) -> crate::Result<Self> {
        Ok(Self::with_transport(Arc::new(HttpTransport::new(
            url,
            request_timeout,
            edge,
        )?)))
    }

    /// A client that reaches the node through `transport`.
    pub fn with_transport(transport: Arc<dyn RpcTransport>) -> Self {
        Self { transport }
    }

    async fn rpc<T>(
        &self,
        method: &str,
        params: serde_json::Value,
        maximum: usize,
    ) -> crate::Result<T>
    where
        T: DeserializeOwned,
    {
        let result = self.transport.call(method, params, maximum).await?;
        Ok(serde_json::from_value(result).map_err(ClientError::from)?)
    }

    pub async fn send(&self, wire: &[u8]) -> crate::Result<B256> {
        let expected = NativeTx::decode_wire(wire)
            .map_err(|_| ClientError::InvalidResponse("invalid signed request"))?
            .tx_id()
            .0;
        let returned: B256 = self
            .rpc(
                "vera_sendNativeTx",
                serde_json::json!([Bytes::copy_from_slice(wire)]),
                4096,
            )
            .await?;
        if returned != expected {
            return Err(ClientError::InvalidResponse("submission ID mismatch").into());
        }
        Ok(expected)
    }

    pub async fn receipt(
        &self,
        hash: B256,
        trusted: &ConsensusPublicKey,
    ) -> crate::Result<Option<ReceiptResponse>> {
        let response: Option<ReceiptResponse> = self
            .rpc(
                "vera_getReceiptProof",
                serde_json::json!([hash]),
                RECEIPT_RESPONSE_BYTES,
            )
            .await?;
        if let Some(response) = &response {
            response.verify(hash, trusted).map_err(ClientError::from)?;
        }
        Ok(response)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(transparent)]
    Http(#[from] net::Error),
    #[error("RPC error ({code}): {message}")]
    Rpc { code: i64, message: String },
    #[error("invalid RPC response: {0}")]
    InvalidResponse(&'static str),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Receipt(#[from] vera_domain::ReceiptResponseError),
    /// A transport other than HTTP could not carry the call.
    #[error("transport: {message}")]
    Transport {
        /// Whether the same call may succeed if sent again.
        retryable: bool,
        message: String,
    },
    /// The node is a backup of its deployment's active device and took no
    /// submission, and no route to the active device took it either.
    #[error("transport: {message}")]
    Standby {
        /// Whether the route to the active device may take it if sent again.
        retryable: bool,
        message: String,
    },
}

impl ClientError {
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Http(_)
                | Self::Rpc {
                    code: -32002 | -32000,
                    ..
                }
                | Self::Transport {
                    retryable: true,
                    ..
                }
                | Self::Standby {
                    retryable: true,
                    ..
                }
        )
    }

    /// Whether the node is a backup that took no submission.
    pub fn standby(&self) -> bool {
        matches!(self, Self::Standby { .. })
    }
}

#[cfg(test)]
pub(super) mod tests;

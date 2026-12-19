use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use alloy_primitives::{Bytes, B256};
use defra_core::thread_bounds::MaybeBoxFuture;
use serde::de::DeserializeOwned;
use vera_domain::{
    AncestryProof, FinalityTrust, LightBlock, NativeRequest, ReceiptResponse, ReceiptResponseError,
    LIGHT_BLOCK_RESPONSE_BYTES, RECEIPT_RESPONSE_BYTES,
};

use super::follow::HolderTrust;
use super::transport::RpcTransport;

use net::http as http_client;

pub struct VeraRsClient {
    transport: Arc<dyn RpcTransport>,
}

/// JSON-RPC over HTTP to the node at `url`.
pub(super) struct HttpTransport {
    target: Target,
    http: http_client::Client,
    next_id: AtomicU64,
}

enum Target {
    Fixed(String),
    Hybrid(vera_client::HybridRpcEndpoint),
}

impl HttpTransport {
    pub(super) fn new(
        url: String,
        request_timeout: Duration,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        Self::with_target(Target::Fixed(url), request_timeout, edge)
    }

    fn with_target(
        target: Target,
        request_timeout: Duration,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        let mut http = http_client::Client::builder(edge.clone());
        if matches!(target, Target::Hybrid(_)) {
            http = http.no_proxy().no_redirect();
        }
        Ok(Self {
            target,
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
        let endpoint;
        let url = match &self.target {
            Target::Fixed(url) => url.as_str(),
            Target::Hybrid(route) => {
                endpoint = route.url();
                endpoint.as_str()
            }
        };
        let mut response = self
            .http
            .post(url)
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
        Ok(Self::with_transport(Self::http_transport(
            url,
            request_timeout,
            edge,
        )?))
    }

    /// Build the HTTP submission and receipt channel used by network clients.
    pub fn http_transport(
        url: String,
        request_timeout: Duration,
        edge: &edge::Edge,
    ) -> crate::Result<Arc<dyn RpcTransport>> {
        Ok(Arc::new(HttpTransport::new(url, request_timeout, edge)?))
    }

    /// Build a submission transport that shares a verified route with the archive client.
    pub fn hybrid_http_transport(
        endpoint: vera_client::HybridRpcEndpoint,
        request_timeout: Duration,
        edge: &edge::Edge,
    ) -> crate::Result<Arc<dyn RpcTransport>> {
        Ok(Arc::new(HttpTransport::with_target(
            Target::Hybrid(endpoint),
            request_timeout,
            edge,
        )?))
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

    /// Fetch the configured holder's advertised finalized block for independent verification.
    pub async fn holder_finalized_head(&self, deployment: u64) -> crate::Result<LightBlock> {
        if let Some(head) = self.transport.embedded_holder_head(deployment).await? {
            return Ok(head);
        }
        let status: vera_client::NodeStatus = serde_json::from_value(
            self.transport
                .call_holder("vera_nodeStatus", serde_json::json!([]), 64 << 10)
                .await?,
        )
        .map_err(ClientError::from)?;
        if status.chain_id != deployment {
            return Err(ClientError::InvalidResponse("holder status names another chain").into());
        }
        let height = status
            .finalized_height
            .max(status.head_height)
            .filter(|height| *height > 0)
            .ok_or(ClientError::InvalidResponse(
                "holder has no finalized revision",
            ))?;
        let head: LightBlock = serde_json::from_value(
            self.transport
                .call_holder(
                    "vera_getLightBlock",
                    serde_json::json!([height]),
                    LIGHT_BLOCK_RESPONSE_BYTES,
                )
                .await?,
        )
        .map_err(ClientError::from)?;
        if head.height != height {
            return Err(
                ClientError::InvalidResponse("holder proof differs from reported height").into(),
            );
        }
        Ok(head)
    }

    pub(super) async fn ancestry_proof(
        &self,
        ancestor: u64,
        height: u64,
    ) -> crate::Result<AncestryProof> {
        self.rpc(
            "vera_getAncestryProof",
            serde_json::json!([format!("0x{ancestor:x}"), format!("0x{height:x}")]),
            2 * vera_domain::MAX_ANCESTRY_PROOF_BYTES + 1024,
        )
        .await
    }

    pub async fn send(&self, wire: &[u8]) -> crate::Result<B256> {
        let expected = NativeRequest::decode_wire(wire)
            .map(NativeRequest::into_native)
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
        trusted: &(impl FinalityTrust + Sync),
    ) -> crate::Result<Option<ReceiptResponse>> {
        let response = self.fetch_receipt(hash).await?;
        if let Some(response) = &response {
            response
                .verify_with_finality(hash, trusted)
                .map_err(ClientError::from)?;
        }
        Ok(response)
    }

    pub(crate) async fn receipt_with_live_finality(
        &self,
        hash: B256,
        trusted: &HolderTrust,
    ) -> crate::Result<Option<ReceiptResponse>> {
        let response = self.fetch_receipt(hash).await?;
        if let Some(response) = &response {
            edge::compat(trusted.proofs().verify_receipt_response(hash, response))
                .await
                .map_err(|error| match error.downcast::<ReceiptResponseError>() {
                    Ok(receipt) => crate::ProviderError::from(ClientError::from(receipt)),
                    Err(error) => {
                        crate::ProviderError::Unavailable(format!("receipt finality: {error}"))
                    }
                })?;
            // The proof client follows the schedule into the receipt's epoch;
            // the holder check then names the device that signed it.
            response
                .verify_with_finality(hash, trusted)
                .map_err(ClientError::from)?;
        }
        Ok(response)
    }

    async fn fetch_receipt(&self, hash: B256) -> crate::Result<Option<ReceiptResponse>> {
        self.rpc(
            "vera_getReceiptProof",
            serde_json::json!([hash]),
            RECEIPT_RESPONSE_BYTES,
        )
        .await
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

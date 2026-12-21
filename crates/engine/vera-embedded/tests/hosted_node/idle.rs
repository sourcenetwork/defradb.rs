use std::sync::atomic::{AtomicUsize, Ordering};

use futures::future::BoxFuture;
use serde_json::Value;
use vera::vera_rs::{AcpTransport, HeaderStream, TransportError};
use vera_embedded::EmbeddedTransport;

/// The holder has reopened its history but cannot answer the first challenge.
pub(super) struct StartingHolder {
    pub transport: EmbeddedTransport,
    pub challenges: AtomicUsize,
}

impl AcpTransport for StartingHolder {
    fn call(
        &self,
        method: &'static str,
        params: Value,
        max_bytes: usize,
    ) -> BoxFuture<'_, Result<Value, TransportError>> {
        if method == "vera_witnessHead" && self.challenges.fetch_add(1, Ordering::Relaxed) == 0 {
            return Box::pin(async move {
                Err(TransportError::Rpc {
                    method,
                    code: -32002,
                    message: "head evidence is not ready".into(),
                })
            });
        }
        self.transport.call(method, params, max_bytes)
    }

    fn subscribe_headers(&self) -> BoxFuture<'_, Result<HeaderStream, TransportError>> {
        self.transport.subscribe_headers()
    }
}

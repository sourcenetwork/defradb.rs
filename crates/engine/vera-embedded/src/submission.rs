//! The submission transport: native transactions and their receipts.

use std::sync::Arc;

use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSendSync};
use serde_json::Value;
use vera::vera_rs::{ClientError, RpcTransport};

use crate::call::{call, call_on, linked};
use crate::deadline::bounded;
use crate::error::{EmbeddedError, Failure};
use crate::sent::{Sent, Stops};
use crate::EmbeddedTransport;

/// The method that sends a signed request; its result is the submission ID.
pub(crate) const SEND: &str = "vera_sendNativeTx";

/// The method that asks for a submission's receipt by its ID; its result is
/// `null` while the node has none.
const RECEIPT: &str = "vera_getReceiptProof";

impl EmbeddedTransport {
    /// Relay a signed submission after an explicit refusal from the local backup.
    /// Proofs and receipts use the local node. The sealed bulletin watermark
    /// is sampled from the configured holder while the local node is a backup.
    pub fn with_submission_relay(&self, active: Arc<dyn RpcTransport>) -> impl RpcTransport {
        BackupSubmissionRelay {
            local: self.clone(),
            active,
        }
    }

    async fn holder_call(
        &self,
        method: &str,
        params: Value,
        max_bytes: usize,
        relay: Option<&dyn RpcTransport>,
    ) -> vera::Result<Value> {
        let target = self.rpc.target().ok_or_else(|| {
            vera::ProviderError::Unavailable("the embedded Vera node is stopped".into())
        })?;
        let response = if target.backup {
            let relay = relay.ok_or_else(|| {
                vera::ProviderError::Unavailable("no Vera holder route for sealed bulletin".into())
            })?;
            relay.call_holder(method, params, max_bytes).await?
        } else {
            call_on(
                self,
                &target.rpc,
                method,
                params,
                max_bytes,
                self.request_timeout,
            )
            .await
            .map_err(client_error)?
        };
        if !self
            .rpc
            .target()
            .is_some_and(|current| Arc::ptr_eq(&current, &target))
        {
            return Err(vera::ProviderError::Unavailable(
                "Vera holder route changed while reading the finalized revision".into(),
            ));
        }
        Ok(response)
    }

    async fn submit(
        &self,
        params: Value,
        max_bytes: usize,
        relay: Option<&dyn RpcTransport>,
    ) -> vera::Result<Value> {
        let deadline = self.request_timeout;
        let rpc = linked(self, SEND).map_err(client_error)?;
        let fallback = relay.map(|active| (active, params.clone()));
        let forward = self
            .rpc
            .forwarder()
            .map(|forwarder| (forwarder, params.clone(), std::time::Instant::now()));
        match call_on(self, &rpc, SEND, params, max_bytes, deadline).await {
            Ok(id) => {
                if let Some(submission) = id.as_str() {
                    self.rpc.sent().record(submission, &rpc);
                }
                Ok(id)
            }
            Err(Failure::Channel(EmbeddedError::Backup { method })) => {
                if let Some((active, params)) = fallback {
                    return active.call(SEND, params, max_bytes).await;
                }
                let Some((forwarder, params, started)) = forward else {
                    return Err(
                        client_error(Failure::Channel(EmbeddedError::Backup { method })).into(),
                    );
                };
                let wire = submission_wire(params)?;
                let remaining = deadline.saturating_sub(started.elapsed());
                let id = match bounded(&self.edge, SEND, remaining, forwarder.forward(wire)).await {
                    Ok(forwarded) => {
                        forwarded.map_err(|error| not_relayed(error, Relay::Answered))?
                    }
                    Err(failure) => {
                        return Err(not_relayed(client_error(failure), Relay::Unanswered).into());
                    }
                };
                let encoded = serde_json::to_string(&id).map_err(ClientError::Json)?;
                if !crate::call::within(encoded.len(), max_bytes) {
                    return Err(client_error(Failure::TooLarge).into());
                }
                // The local backup never took this request. Its proof can still
                // arrive through the verified history of the active device.
                Ok(Value::String(id))
            }
            Err(error) => Err(client_error(error).into()),
        }
    }
}

struct BackupSubmissionRelay {
    local: EmbeddedTransport,
    active: Arc<dyn RpcTransport>,
}

impl RpcTransport for BackupSubmissionRelay {
    fn call_holder<'request>(
        &'request self,
        method: &'request str,
        params: Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'request, vera::Result<Value>> {
        Box::pin(
            self.local
                .holder_call(method, params, max_bytes, Some(self.active.as_ref())),
        )
    }

    fn call<'request>(
        &'request self,
        method: &'request str,
        params: Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'request, vera::Result<Value>> {
        if method == SEND {
            Box::pin(
                self.local
                    .submit(params, max_bytes, Some(self.active.as_ref())),
            )
        } else {
            self.local.call(method, params, max_bytes)
        }
    }
}

pub type SubmissionForwardFuture<'a> = MaybeBoxFuture<'a, Result<String, ClientError>>;

/// The host's authenticated route to the deployment's current active device.
/// `wire` is the original signed request as sent to Vera. The receiver must
/// check the deployment and term before dispatching it to its local node.
pub trait SubmissionForwarder: MaybeSendSync {
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "vera.rs's transport error, which its RPC client reads"
        )
    )]
    fn forward(&self, wire: String) -> SubmissionForwardFuture<'_>;
}

impl RpcTransport for EmbeddedTransport {
    #[cfg(feature = "node")]
    fn embedded_holder_head(
        &self,
        deployment: u64,
    ) -> MaybeBoxFuture<'_, vera::Result<Option<vera_domain::LightBlock>>> {
        Box::pin(async move {
            let Some(target) = self.rpc.target() else {
                return Err(vera::ProviderError::Unavailable(
                    "the embedded Vera node is stopped".into(),
                ));
            };
            let Some(query) = &target.holder_head else {
                return Ok(None);
            };
            let unavailable = |reason: String| vera::ProviderError::Unavailable(reason);
            let fetch = async {
                let head = query
                    .query()
                    .await
                    .map_err(|error| unavailable(error.to_string()))?;
                // Subscribe before reading the status, so no header that
                // reaches the head finalizes unseen between the two.
                const SUBSCRIBE_HEADERS: &str = "vera_subscribeHeaders";
                let mut headers = bounded(
                    &self.edge,
                    SUBSCRIBE_HEADERS,
                    crate::deadline::SUBSCRIPTION,
                    target.rpc.subscribe(SUBSCRIBE_HEADERS, Vec::new(), 8),
                )
                .await
                .map_err(client_error)?
                .map_err(|error| client_error(Failure::from_node(SUBSCRIBE_HEADERS, error)))?;
                let status = call_on(
                    self,
                    &target.rpc,
                    "vera_nodeStatus",
                    serde_json::json!([]),
                    64 << 10,
                    self.request_timeout,
                )
                .await
                .map_err(client_error)?;
                let status: vera_client::NodeStatus =
                    serde_json::from_value(status).map_err(ClientError::from)?;
                if status.chain_id != deployment {
                    return Err(
                        ClientError::InvalidResponse("holder status names another chain").into(),
                    );
                }
                let mut reached = status
                    .finalized_height
                    .is_some_and(|height| height >= head.height);
                while !reached {
                    let next = bounded(
                        &self.edge,
                        SUBSCRIBE_HEADERS,
                        self.request_timeout,
                        headers.next::<vera_domain::GossipHeader>(),
                    )
                    .await
                    .map_err(client_error)?;
                    let header = match next {
                        Some(Ok(header)) => header,
                        Some(Err(error)) => {
                            return Err(
                                client_error(Failure::from_node(SUBSCRIBE_HEADERS, error)).into()
                            );
                        }
                        None => {
                            return Err(unavailable(
                                "Vera holder header subscription ended".into(),
                            ));
                        }
                    };
                    if !self
                        .rpc
                        .target()
                        .is_some_and(|current| Arc::ptr_eq(&current, &target))
                    {
                        return Err(unavailable(
                            "Vera holder changed while reading its finalized head".into(),
                        ));
                    }
                    if header.chain_id != deployment {
                        return Err(ClientError::InvalidResponse(
                            "holder header names another chain",
                        )
                        .into());
                    }
                    reached = header.height >= head.height;
                }
                let proof = call_on(
                    self,
                    &target.rpc,
                    "vera_getLightBlock",
                    serde_json::json!([head.height]),
                    vera_domain::LIGHT_BLOCK_RESPONSE_BYTES,
                    self.request_timeout,
                )
                .await
                .map_err(client_error)?;
                let proof: vera_domain::LightBlock =
                    serde_json::from_value(proof).map_err(ClientError::from)?;
                if proof.height != head.height || proof.block_hash.parse().ok() != Some(head.block)
                {
                    return Err(ClientError::InvalidResponse(
                        "holder proof differs from its authenticated head",
                    )
                    .into());
                }
                if !self
                    .rpc
                    .target()
                    .is_some_and(|current| Arc::ptr_eq(&current, &target))
                {
                    return Err(unavailable(
                        "Vera holder changed while reading its finalized head".into(),
                    ));
                }
                Ok(Some(proof))
            };
            self.edge
                .timeout(self.request_timeout, fetch)
                .await
                .map_err(|error| unavailable(error.to_string()))?
        })
    }

    fn call_holder<'request>(
        &'request self,
        method: &'request str,
        params: Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'request, vera::Result<Value>> {
        Box::pin(self.holder_call(method, params, max_bytes, None))
    }

    fn call<'request>(
        &'request self,
        method: &'request str,
        params: Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'request, vera::Result<Value>> {
        Box::pin(async move {
            let deadline = self.request_timeout;
            match method {
                SEND => self.submit(params, max_bytes, None).await,
                RECEIPT => {
                    let submission = params.get(0).and_then(Value::as_str).map(str::to_owned);
                    let answer = call(self, method, params, max_bytes, deadline).await;
                    match submission {
                        Some(submission) => receipt(self.rpc.sent(), &submission, answer),
                        None => answer,
                    }
                    .map_err(|failure| client_error(failure).into())
                }
                _ => call(self, method, params, max_bytes, deadline)
                    .await
                    .map_err(|failure| client_error(failure).into()),
            }
        })
    }
}

fn submission_wire(params: Value) -> Result<String, ClientError> {
    let param = match params {
        Value::Array(mut params) if params.len() == 1 => params.pop(),
        _ => None,
    };
    if let Some(Value::String(wire)) = param {
        return Ok(wire);
    }
    Err(ClientError::InvalidResponse(
        "expected one signed native submission",
    ))
}

/// The node's `answer` to an ask for `submission`'s receipt, unless the
/// node that took the submission has stopped and the node that answers in
/// its place holds no receipt for it: then the ask is answered as the
/// stopped node would answer it, with [`EmbeddedError::Stopped`]. A switch
/// stops a node and starts the next behind the same link, so a wait whose
/// asks all fell outside that gap would otherwise ask a node that never
/// took the submission until its deadline
/// (proofs/tla/EmbeddedReceiptSwitch.tla, Records and NullOnly).
pub(crate) fn receipt<N>(
    sent: &Sent<N>,
    submission: &str,
    answer: Result<Value, Failure>,
) -> Result<Value, Failure>
where
    N: Stops,
{
    match answer {
        Ok(Value::Null) if sent.taken_by_stopped(submission) => {
            Err(Failure::Channel(EmbeddedError::Stopped {
                method: RECEIPT.to_owned(),
            }))
        }
        Ok(Value::Null) => Ok(Value::Null),
        Ok(found) => {
            sent.forget(submission);
            Ok(found)
        }
        Err(failure) => Err(failure),
    }
}

/// What the submission client is told, in the terms the HTTP transport uses
/// for the same outcome. A node error keeps its code, so a busy node
/// (`-32002`) is asked again as it is over HTTP, and so is a node that gave
/// no answer in time, as after an HTTP timeout. A stopped node is not, nor a
/// backup, which takes no submission until a switch makes it the active
/// device: the request stays in the worker's journal for the next node, and
/// the backup's refusal is told as [`ClientError::Standby`].
pub(crate) fn client_error(failure: Failure) -> ClientError {
    match failure {
        Failure::Node { code, message } => ClientError::Rpc {
            code: i64::from(code),
            message,
        },
        Failure::TooLarge => ClientError::InvalidResponse("response exceeds byte limit"),
        Failure::Malformed(error) => ClientError::Json(error),
        Failure::Elapsed { method, deadline } => ClientError::Transport {
            retryable: true,
            message: EmbeddedError::Elapsed { method, deadline }.to_string(),
        },
        Failure::Channel(error @ EmbeddedError::Backup { .. }) => ClientError::Standby {
            retryable: false,
            message: error.to_string(),
        },
        Failure::Channel(error) => ClientError::Transport {
            retryable: false,
            message: error.to_string(),
        },
    }
}

/// Whether the forwarder answered before the wait for it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Relay {
    Answered,
    Unanswered,
}

/// What the provider is told when the local backup refused a submission and
/// the forwarder did not deliver it: the node is still a standby for it. A
/// refusal the active device's node gave keeps its code, so it is read as
/// any node's answer (an admission error cannot disprove an earlier send).
/// A forward that gave no answer may still have reached the active
/// device: it is said so, and the provider asks for the receipt before it
/// sends the request again.
fn not_relayed(error: ClientError, relay: Relay) -> ClientError {
    match error {
        ClientError::Rpc { .. } | ClientError::Standby { .. } => error,
        other => {
            let outcome = match relay {
                Relay::Answered => "the active device did not take it",
                Relay::Unanswered => {
                    "the forwarder gave no answer, and the active device may have taken it"
                }
            };
            ClientError::Standby {
                retryable: other.retryable(),
                message: format!(
                    "{}; {outcome}: {other}",
                    EmbeddedError::Backup {
                        method: SEND.to_owned()
                    }
                ),
            }
        }
    }
}

#[cfg(test)]
mod tests;

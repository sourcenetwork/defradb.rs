//! The submission transport: native transactions and their receipts.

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
    fn call<'request>(
        &'request self,
        method: &'request str,
        params: Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'request, vera::Result<Value>> {
        Box::pin(async move {
            let deadline = self.request_timeout;
            match method {
                SEND => {
                    let rpc = linked(self, method).map_err(client_error)?;
                    let forward = self
                        .rpc
                        .forwarder()
                        .map(|forwarder| (forwarder, params.clone(), std::time::Instant::now()));
                    let local = call_on(self, &rpc, method, params, max_bytes, deadline).await;
                    let id = match (local, forward) {
                        (
                            Err(Failure::Channel(EmbeddedError::Backup { .. })),
                            Some((forwarder, params, started)),
                        ) => {
                            let wire = submission_wire(params)?;
                            let remaining = deadline.saturating_sub(started.elapsed());
                            let id =
                                match bounded(&self.edge, SEND, remaining, forwarder.forward(wire))
                                    .await
                                {
                                    Ok(forwarded) => forwarded
                                        .map_err(|error| not_relayed(error, Relay::Answered))?,
                                    Err(failure) => {
                                        return Err(not_relayed(
                                            client_error(failure),
                                            Relay::Unanswered,
                                        )
                                        .into());
                                    }
                                };
                            let encoded = serde_json::to_string(&id).map_err(ClientError::Json)?;
                            if !crate::call::within(encoded.len(), max_bytes) {
                                return Err(client_error(Failure::TooLarge).into());
                            }
                            // The local backup never took this request. Its proof can still
                            // arrive through the verified history of the active device.
                            return Ok(Value::String(id));
                        }
                        (result, _) => result.map_err(client_error)?,
                    };
                    if let Some(submission) = id.as_str() {
                        self.rpc.sent().record(submission, &rpc);
                    }
                    Ok(id)
                }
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

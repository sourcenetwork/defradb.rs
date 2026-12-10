use serde_json::Value;

use crate::deadline::bounded;
use crate::error::{EmbeddedError, Failure};
use crate::submission::{client_error, SEND};
use crate::{SubmissionError as ClientError, SubmissionForwarder};

use super::{HostDevice, HostedNode};

impl HostedNode {
    /// Installs the host's forwarding route for this running deployment.
    /// Existing providers and later role changes share the same route.
    pub fn set_submission_forwarder(
        &self,
        forwarder: std::sync::Arc<dyn SubmissionForwarder>,
    ) -> bool {
        self.link.set_forwarder(forwarder)
    }

    /// Delivers a peer's signed request to this device's local active node.
    /// A peer request never re-enters the forwarding path.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "vera.rs's transport error, which its RPC client reads"
        )
    )]
    pub async fn submit_forwarded(
        &self,
        expected_term: u64,
        wire: String,
        timeout: std::time::Duration,
    ) -> Result<String, ClientError> {
        bounded(&self.edge, SEND, timeout, async {
            let slot = self.held.read().await;
            let Some(node) = slot.node.as_ref() else {
                return Err(client_error(Failure::Channel(EmbeddedError::Stopped {
                    method: SEND.to_owned(),
                })));
            };
            if matches!(slot.device, HostDevice::Backup { .. }) || node.term() != expected_term {
                return Err(ClientError::Transport {
                    retryable: true,
                    message: "the recipient does not hold the requested active term".into(),
                });
            }
            node.rpc()
                .request(SEND, vec![Value::String(wire)])
                .await
                .map_err(|source| client_error(Failure::from_node(SEND, source)))
        })
        .await
        .map_err(client_error)?
    }
}

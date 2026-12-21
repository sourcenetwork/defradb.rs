//! The deployment as the provider reaches it: receipts through its
//! submission transport, the newest certified term through its light client.

use std::sync::Arc;
use std::time::Duration;

use acp_light_client::AcpLightClient;
use alloy_primitives::B256;
use defra_core::thread_bounds::MaybeBoxFuture;
use vera_domain::{
    FinalityTrust, ModuleId, NativeRequest, ReceiptResponse, RefusalKind, RefusingModule,
};

use vera_modules::vera::command_keys::{command_key_record_key, CommandKeyRecord};

use super::{Chain, HolderTrust, Replay, Replayed};
use crate::provider::ProviderError;
use crate::vera_rs::client::{ClientError, VeraRsClient};
use crate::vera_rs::receipt_wait::{until_receipt, Fallback, Start};

pub(crate) struct ProviderChain {
    pub client: Arc<VeraRsClient>,
    pub light_client: Arc<AcpLightClient>,
    /// The finality receipts and their revisions verify under.
    pub trust: HolderTrust,
    /// How long one replay may take, receipt included ([`replay_bound`]).
    pub timeout: Duration,
    /// Longest wait between two asks for a receipt with no new header.
    pub fallback: Arc<Fallback>,
}

/// How long one replay may take: the receipt wait, but never less than one
/// ask and one send can take. Each ends within `request`, a backup's forward
/// included, and the third `request` is the headroom for the answers to come
/// back, so when the replay's first send meets a node that is a backup the
/// replay learns it within the bound and the check defers. A send that ends
/// retryable is sent again, and when only a later send meets the backup the
/// bound can run out first: the replay times out, the term stays unchecked,
/// and the next provider call that decides or sends checks it again.
pub(crate) fn replay_bound(request: Duration, receipt: Duration) -> Duration {
    receipt.max(request.saturating_mul(3))
}

fn unavailable(cause: impl std::fmt::Display) -> ProviderError {
    ProviderError::Unavailable(format!("checking a Vera term: {cause}"))
}

impl ProviderChain {
    /// Whether `response`'s revision is one the newest certified term
    /// admits: a block above that term's cut of an earlier term was finalized
    /// by a device the term replaced.
    pub(crate) fn admitted(&self, response: &ReceiptResponse) -> crate::Result<bool> {
        let block = self
            .trust
            .finalized_block(&response.revision)
            .map_err(unavailable)?;
        Ok(self
            .light_client
            .header_chain()
            .certified_term_change()
            .is_none_or(|certificate| certificate.admits(block.height, block.term)))
    }

    async fn receipt(&self, submission: B256) -> crate::Result<Option<ReceiptResponse>> {
        self.client
            .receipt_with_live_finality(submission, &self.trust)
            .await
            .map_err(unavailable)
    }

    /// Checks that the active term certifies the key a hybrid replay was
    /// signed with. `Ok(false)` when the term holds no binding for the signer:
    /// a take-over at a cut before its enrollment removed it, so this device
    /// cannot send the request, and the check is deferred like a backup's.
    async fn require_replay_signing_key(&self, request: &NativeRequest) -> crate::Result<bool> {
        let NativeRequest::Hybrid(request) = request else {
            return Ok(true);
        };
        let headers = self.light_client.header_chain();
        let term = headers
            .certified_term_change()
            .ok_or_else(|| unavailable("hybrid replay requires a certified term"))?;
        let key = command_key_record_key(&request.native().bls_pubkey.0);
        let response = crate::vera_rs::provider::verified::verified(headers, || async {
            self.light_client
                .read_current_record(ModuleId::Vera, &key)
                .await
                .map_err(crate::vera_rs::provider::verified::ProofReadError::from)
        })
        .await
        .map_err(unavailable)?;
        if headers
            .certified_term_change()
            .is_none_or(|current| current != term)
        {
            return Err(unavailable(
                "the certified term changed while checking the hybrid replay key",
            ));
        }
        let Some(record) = response.record.value else {
            return Ok(false);
        };
        let binding = CommandKeyRecord::decode(&record).map_err(unavailable)?;
        if request.generation() != binding.generation {
            return Err(unavailable(format!(
                "hybrid replay requires key generation {}, but the active term certifies generation {}",
                request.generation(), binding.generation,
            )));
        }
        request
            .verify(&term.genesis_id.0, &binding.public_key)
            .map_err(|_| {
                unavailable(
                    "the active term certifies a different key for the hybrid replay signer",
                )
            })?;
        Ok(true)
    }

    /// Sends `wire` until it is confirmed at a revision the newest certified
    /// term admits, asking at each newly verified height
    /// (`receipt_wait.rs`). A node that is a backup takes no submission and
    /// none is relayed: the wait ends there, with nothing sent.
    async fn send_and_confirm(&self, wire: &[u8]) -> crate::Result<Replay> {
        let request = NativeRequest::decode_wire(wire).map_err(unavailable)?;
        let submission = request.native().tx_id().0;
        let standby = std::sync::atomic::AtomicBool::new(false);
        let standby = &standby;
        let response = until_receipt(
            self.light_client.as_ref(),
            &self.fallback,
            Start::Ask,
            || async move {
                match self.receipt(submission).await? {
                    Some(response) if self.admitted(&response)? => Ok(Some(response)),
                    _ => Ok(None),
                }
            },
            || async {
                if !self.require_replay_signing_key(&request).await? {
                    standby.store(true, std::sync::atomic::Ordering::Relaxed);
                    return Err(unavailable(
                        "the active term has no binding for the hybrid replay signer",
                    ));
                }
                match self.client.send(wire).await {
                    Ok(_) => Ok(true),
                    Err(error) if error.client_error().is_some_and(ClientError::standby) => {
                        standby.store(true, std::sync::atomic::Ordering::Relaxed);
                        Err(unavailable(error))
                    }
                    Err(error) if error.client_error().is_some_and(ClientError::retryable) => {
                        Ok(false)
                    }
                    // An admission error cannot disprove an earlier send.
                    Err(error) if matches!(error.client_error(), Some(ClientError::Rpc { .. })) => {
                        Ok(true)
                    }
                    Err(error) => Err(unavailable(error)),
                }
            },
        )
        .await;
        let response = match response {
            Err(_) if standby.load(std::sync::atomic::Ordering::Relaxed) => {
                return Ok(Replay::Standby);
            }
            response => response?,
        };
        let receipt = response
            .verify_with_finality(submission, &self.trust)
            .map_err(unavailable)?;
        Ok(Replay::Answered(Replayed {
            executed: receipt.success(),
            exists: receipt.refusal.as_ref().is_some_and(|refusal| {
                refusal.module == RefusingModule::Acp && refusal.kind == RefusalKind::AlreadyExists
            }),
            height: response.revision.height,
            // Bound by the block the receipt verified against: the time Vera
            // judged the request's authority at, whatever headers came since.
            time: response.revision.timestamp,
        }))
    }
}

impl Chain for ProviderChain {
    fn holds(&self, submission: B256) -> MaybeBoxFuture<'_, crate::Result<bool>> {
        Box::pin(async move {
            match self.receipt(submission).await? {
                Some(response) => self.admitted(&response),
                None => Ok(false),
            }
        })
    }

    fn replay<'a>(&'a self, wire: &'a [u8]) -> MaybeBoxFuture<'a, crate::Result<Replay>> {
        Box::pin(async move {
            nuclei::time::timeout(self.timeout, self.send_and_confirm(wire))
                .await
                .map_err(|_| unavailable("a request sent again was not confirmed in time"))?
        })
    }

    fn subtracts<'a>(&'a self, policy: &'a str) -> MaybeBoxFuture<'a, bool> {
        Box::pin(async move {
            match edge::compat(self.light_client.read_policy(policy)).await {
                Ok(proof) => proof
                    .value
                    .as_deref()
                    .is_none_or(super::subtraction::record_subtracts),
                Err(_) => true,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::replay_bound;

    #[test]
    fn a_replay_outlasts_its_ask_and_its_send() {
        let second = Duration::from_secs(1);
        assert_eq!(replay_bound(5 * second, 30 * second), 30 * second);
        assert_eq!(
            replay_bound(5 * second, second),
            15 * second,
            "a short receipt wait leaves a backup's forward time to answer"
        );
    }
}

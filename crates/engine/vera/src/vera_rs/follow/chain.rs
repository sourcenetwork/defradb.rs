//! The deployment as the provider reaches it: receipts through its
//! submission transport, the newest certified term through its light client.

use std::sync::Arc;
use std::time::Duration;

use acp_light_client::AcpLightClient;
use alloy_primitives::B256;
use defra_core::thread_bounds::MaybeBoxFuture;
use vera_domain::{ConsensusPublicKey, NativeTx, ReceiptResponse, RefusalKind, RefusingModule};
use vera_modules::acp::types::PolicyRecord;

use super::{Chain, Replay, Replayed};
use crate::provider::ProviderError;
use crate::vera_rs::client::{ClientError, VeraRsClient};
use crate::vera_rs::receipt_wait::{until_receipt, Fallback, Start};

pub(crate) struct ProviderChain {
    pub client: Arc<VeraRsClient>,
    pub light_client: Arc<AcpLightClient>,
    pub trusted: ConsensusPublicKey,
    /// How long one replay waits for its receipt.
    pub timeout: Duration,
    /// Longest wait between two asks for a receipt with no new header.
    pub fallback: Arc<Fallback>,
}

fn unavailable(cause: impl std::fmt::Display) -> ProviderError {
    ProviderError::Unavailable(format!("checking a Vera term: {cause}"))
}

impl ProviderChain {
    /// Whether `response`'s revision is one the newest certified term
    /// admits: a block above that term's cut of an earlier term was finalized
    /// by a device the term replaced.
    pub(crate) fn admitted(&self, response: &ReceiptResponse) -> crate::Result<bool> {
        let block = vera_domain::verify_finalized_block(&response.revision, &self.trusted)
            .map_err(unavailable)?;
        Ok(self
            .light_client
            .header_chain()
            .term_certificate()
            .is_none_or(|certificate| certificate.admits(block.height, block.term)))
    }

    async fn receipt(&self, submission: B256) -> crate::Result<Option<ReceiptResponse>> {
        self.client
            .receipt(submission, &self.trusted)
            .await
            .map_err(unavailable)
    }

    /// Sends `wire` until it is confirmed at a revision the newest certified
    /// term admits, asking at each newly verified height
    /// (`receipt_wait.rs`). A node that is a backup takes no submission and
    /// none is relayed: the wait ends there, with nothing sent.
    async fn send_and_confirm(&self, wire: &[u8]) -> crate::Result<Replay> {
        let submission = NativeTx::decode_wire(wire).map_err(unavailable)?.tx_id().0;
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
            || async move {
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
            .verify(submission, &self.trusted)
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
            let Ok(proof) = edge::compat(self.light_client.read_policy(policy)).await else {
                return true;
            };
            let Some(record) = proof
                .value
                .as_deref()
                .and_then(|bytes| serde_json::from_slice::<PolicyRecord>(bytes).ok())
            else {
                return true;
            };
            subtracting(
                record
                    .policy
                    .resources
                    .iter()
                    .flat_map(|resource| &resource.permissions)
                    .map(|permission| permission.effective.to_string()),
            )
        })
    }
}

/// Whether any of `expressions`, permission expressions as acp prints them,
/// subtracts. acp prints a subtraction as `left - right`, with a space on
/// each side, and a relation followed to another object as
/// `tupleset->computed`, with none; names hold no `-`.
fn subtracting(expressions: impl IntoIterator<Item = String>) -> bool {
    expressions
        .into_iter()
        .any(|expression| expression.contains(" - "))
}

#[cfg(test)]
mod tests {
    use super::subtracting;

    #[test]
    fn only_a_subtraction_lets_a_grant_take_access_away() {
        let printed = |expressions: &[&str]| {
            subtracting(
                expressions
                    .iter()
                    .map(|expression| (*expression).to_owned()),
            )
        };
        assert!(printed(&["owner + (reader - blocked)"]));
        assert!(printed(&["owner", "owner + reader - blocked"]));
        assert!(!printed(&["owner + (reader + parent->reader)"]));
        assert!(!printed(&["owner + (reader & member)"]));
        assert!(!printed(&[]));
    }
}

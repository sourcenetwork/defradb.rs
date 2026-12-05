//! The deployment as the provider reaches it: receipts through its
//! submission transport, the newest certified term through its light client.

use std::sync::Arc;
use std::time::Duration;

use acp_light_client::AcpLightClient;
use alloy_primitives::B256;
use defra_core::thread_bounds::MaybeBoxFuture;
use vera_domain::{
    ConsensusPublicKey, NativeRequest, ReceiptResponse, RefusalKind, RefusingModule,
};

use super::{Chain, Replayed};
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
    /// (`receipt_wait.rs`).
    async fn send_and_confirm(&self, wire: &[u8]) -> crate::Result<Replayed> {
        let submission = NativeRequest::decode_wire(wire)
            .map(NativeRequest::into_native)
            .map_err(unavailable)?
            .tx_id()
            .0;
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
        .await?;
        let receipt = response
            .verify(submission, &self.trusted)
            .map_err(unavailable)?;
        Ok(Replayed {
            executed: receipt.success(),
            exists: receipt.refusal.as_ref().is_some_and(|refusal| {
                refusal.module == RefusingModule::Acp && refusal.kind == RefusalKind::AlreadyExists
            }),
            height: response.revision.height,
        })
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

    fn replay<'a>(&'a self, wire: &'a [u8]) -> MaybeBoxFuture<'a, crate::Result<Replayed>> {
        Box::pin(async move {
            nuclei::time::timeout(self.timeout, self.send_and_confirm(wire))
                .await
                .map_err(|_| unavailable("a request sent again was not confirmed in time"))?
        })
    }
}

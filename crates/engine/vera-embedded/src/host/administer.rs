//! Sending an administrative request the account key approved.
//!
//! The approvals authorize the request; the native request that carries it
//! only delivers it, so any signer may send it. Each request goes out under
//! a signer of its own from operating-system randomness, whose first
//! sequence it takes: nothing is journaled, and nothing is shared with the
//! document ACP provider's worker. A request sent twice is applied once:
//! the administrative sequence it names is taken by the first, and the
//! second is refused. A host that resends after a crash or a dropped wait
//! cannot tell its own first send from another request, so a device change
//! refused for its sequence alone, whose sequence is taken and whose change
//! the device list shows, returns as applied.

use std::time::Duration;

use alloy_primitives::B256;
use alloy_sol_types::SolCall as _;
use serde_json::json;
use vera_client::{BlsSigner, VERA_ADDRESS};
use vera_domain::{ExecutionReceipt, ReceiptResponse, Refusal, RefusalKind, RefusingModule};
use vera_jsonrpc::LocalRpc;
use vera_modules::vera::abi::IVera;
use vera_modules::vera::administration::{
    AdministrativeCommand, AdministrativeRequest, SignedAdministrativeRequest,
};
use vera_modules::vera::command_keys::CommandKeyChange;

use super::{Bounded, HostError, HostedNode};

/// How long the wait for a receipt pauses between two asks.
const RECEIPT_POLL: Duration = Duration::from_millis(100);

/// Vera's reason for an administrative request whose genesis, sequence or
/// expiry is not the state's, which it checks before anything else.
const SEQUENCE_MISMATCH: &str = "deployment, sequence or expiration mismatch";

impl HostedNode {
    pub(super) async fn catch_up_for_administration(&self, rpc: &LocalRpc) -> crate::Result<()> {
        match self.unless_stopped(self.refresh_finality(rpc)).await {
            Bounded::Done(result) => result?,
            Bounded::Elapsed => {
                return Err(HostError::Trust(format!(
                    "committee verification did not catch up within {:?}",
                    self.start_deadline
                ))
                .into());
            }
            Bounded::Stopped => return Err(HostError::NotRunning.into()),
            Bounded::Runtime(error) => return Err(HostError::Runtime(error).into()),
        }
        Ok(())
    }

    /// Prepare the first enrollment of a staged command key for operator
    /// approval. The request expires at the supplied Unix timestamp.
    pub async fn hybrid_enrollment_request(
        &self,
        change: CommandKeyChange,
        expires_at: u64,
    ) -> crate::Result<AdministrativeRequest> {
        if change.expected_generation != 0 {
            return Err(HostError::Administration(
                "command key enrollment requires the first generation".into(),
            )
            .into());
        }
        self.administrative_request(
            AdministrativeCommand::EnrollHybridCommandKey(change.encode()),
            expires_at,
        )
        .await
    }

    /// This device's voter key enrollment ([`voter_enrollment`](Self::voter_enrollment))
    /// as the administrative request for the account key to approve, at the
    /// sequence this node's state expects next. It expires at the supplied
    /// Unix timestamp. The active device applies it
    /// ([`administer`](Self::administer)); a backup's state may lag behind
    /// the active device's, and a request at a sequence already taken is
    /// refused there.
    pub async fn voter_enrollment_request(
        &self,
        expires_at: u64,
    ) -> crate::Result<AdministrativeRequest> {
        let rpc = self.rpc().await?;
        let sequence = self.administrative_sequence(&rpc).await?;
        let enrollment = self.voter_enrollment(sequence).await?;
        Ok(AdministrativeRequest {
            genesis_id: self.genesis_id,
            sequence,
            expires_at,
            command: AdministrativeCommand::EnrollDeviceVoterKey(enrollment.encode()),
        })
    }

    pub(super) async fn administrative_request(
        &self,
        command: AdministrativeCommand,
        expires_at: u64,
    ) -> crate::Result<AdministrativeRequest> {
        let rpc = self.rpc().await?;
        let sequence = self.administrative_sequence(&rpc).await?;
        Ok(AdministrativeRequest {
            genesis_id: self.genesis_id,
            sequence,
            expires_at,
            command,
        })
    }

    /// Send `signed` to the node and return once a finalized block applied
    /// it, its receipt verified under the home's committees.
    ///
    /// Only the active device takes it: a backup refuses submissions. The
    /// wait ends at the start deadline and when a stop begins; the request
    /// may still apply after that, which [`devices`](Self::devices) shows.
    /// A device change refused for its administrative sequence, which the
    /// state took, returns as applied when [`devices`](Self::devices) shows
    /// its change: the device listed for [`AddDevice`], listed once and
    /// removed for [`RemoveDevice`]. That is the resend of a request that
    /// applied while its host was not waiting. Any other request the
    /// deployment refused, for an approval that does not verify, a sequence
    /// another request took first, an expired request or a device already
    /// listed or never listed, fails with
    /// [`HostError::AdministrationRefused`] and the refusal Vera recorded.
    ///
    /// [`AddDevice`]: AdministrativeCommand::AddDevice
    /// [`RemoveDevice`]: AdministrativeCommand::RemoveDevice
    pub async fn administer(&self, signed: &SignedAdministrativeRequest) -> crate::Result<()> {
        let rpc = self.rpc().await?;
        self.catch_up_for_administration(&rpc).await?;
        let wire = self.carried(signed)?;
        let submission: B256 = self
            .ask(
                &rpc,
                "vera_sendNativeTx",
                vec![json!(format!("0x{}", hex::encode(wire)))],
            )
            .await?;
        let receipt = match self.unless_stopped(self.receipt(&rpc, submission)).await {
            Bounded::Done(receipt) => receipt?,
            Bounded::Elapsed => {
                return Err(HostError::Administration(format!(
                    "submission {submission:#x} has no receipt within {:?}",
                    self.start_deadline
                ))
                .into());
            }
            Bounded::Stopped => return Err(HostError::NotRunning.into()),
            Bounded::Runtime(error) => return Err(HostError::Runtime(error).into()),
        };
        if receipt.success()
            || (receipt.refusal.as_ref().is_some_and(sequence_refused)
                && self.shows_applied(&rpc, &signed.request).await)
        {
            return Ok(());
        }
        Err(HostError::AdministrationRefused(match receipt.refusal {
            Some(refusal) => refusal.to_string(),
            None => format!("submission {submission:#x} failed"),
        })
        .into())
    }

    /// Whether the node's state took `request`'s administrative sequence and
    /// its device list shows `request`'s change: the device listed for an
    /// addition, a record of it removed for a removal. A state the node
    /// cannot read shows nothing.
    async fn shows_applied(&self, rpc: &LocalRpc, request: &AdministrativeRequest) -> bool {
        let (key, added) = match &request.command {
            AdministrativeCommand::AddDevice(key) => (key, true),
            AdministrativeCommand::RemoveDevice(key) => (key, false),
            _ => return false,
        };
        let taken = self
            .administrative_sequence(rpc)
            .await
            .is_ok_and(|next| next > request.sequence);
        taken
            && self.devices().await.is_ok_and(|devices| {
                devices
                    .get(key)
                    .is_some_and(|entry| entry.removed.is_none() == added)
            })
    }

    /// The native request that carries `signed`, from a signer of its own.
    fn carried(&self, signed: &SignedAdministrativeRequest) -> Result<Vec<u8>, HostError> {
        let failed = |error: &dyn std::fmt::Display| HostError::Administration(error.to_string());
        let request = serde_json::to_vec(signed).map_err(|error| failed(&error))?;
        let call = IVera::applyAdministrationCall {
            request: request.into(),
        };
        BlsSigner::random(self.chain_id)
            .and_then(|signer| signer.sign_native_tx(VERA_ADDRESS, call.abi_encode().into()))
            .map_err(|error| failed(&error))
    }

    /// The verified receipt of `submission`, asked for until the node holds
    /// one. The caller bounds the wait.
    async fn receipt(
        &self,
        rpc: &LocalRpc,
        submission: B256,
    ) -> Result<ExecutionReceipt, HostError> {
        loop {
            let answer: Option<ReceiptResponse> = self
                .ask(rpc, "vera_getReceiptProof", vec![json!(submission)])
                .await?;
            if let Some(answer) = answer {
                return self.verified_receipt(rpc, &answer, submission).await;
            }
            self.edge.sleep(RECEIPT_POLL).await;
        }
    }
}

/// Whether Vera refused an administrative request for its genesis, sequence
/// or expiry, before it read the approvals or the command: the refusal a
/// resend of an applied request gets.
fn sequence_refused(refusal: &Refusal) -> bool {
    refusal.module == RefusingModule::Vera
        && refusal.kind == RefusalKind::InvalidArgument
        && refusal.message().ends_with(SEQUENCE_MISMATCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
    fn only_the_sequence_refusal_reads_as_a_resend() {
        let refusal = |kind, message: &str| Refusal::new(RefusingModule::Vera, kind, message);
        assert!(sequence_refused(&refusal(
            RefusalKind::InvalidArgument,
            "invalid administrative request: deployment, sequence or expiration mismatch",
        )));
        assert!(!sequence_refused(&refusal(
            RefusalKind::InvalidArgument,
            "invalid administrative request: insufficient or duplicate operator approvals",
        )));
        assert!(!sequence_refused(&refusal(
            RefusalKind::Unauthorized,
            "deployment, sequence or expiration mismatch",
        )));
        assert!(!sequence_refused(&Refusal::new(
            RefusingModule::Acp,
            RefusalKind::InvalidArgument,
            "deployment, sequence or expiration mismatch",
        )));
    }
}

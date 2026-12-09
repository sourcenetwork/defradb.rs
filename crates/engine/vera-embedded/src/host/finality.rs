//! The host's own check of a receipt the node returns, under the home's
//! committees.
//!
//! The schedule starts from the committee of epoch 0, which the genesis
//! record determines ([`HostedNode::home_trust`]), and admits each later
//! committee from the node's committee evidence only when its predecessor
//! certified it, as the light client's followed schedule does. It is kept in
//! memory: a host started again rebuilds it from the record.

use std::sync::Mutex;

use alloy_primitives::B256;
use serde_json::json;
use vera_domain::{
    ExecutionReceipt, LightBlockError, Mldsa65TransitionTrust, ReceiptResponse,
    ReceiptResponseError,
};
use vera_jsonrpc::LocalRpc;

use super::{HostError, HostedNode};

/// Most committees one receipt check admits.
const MAX_COMMITTEES: usize = 64;

/// The home's committees the host has verified so far.
#[derive(Debug)]
pub(super) struct HomeFinality(Mutex<Mldsa65TransitionTrust>);

impl HomeFinality {
    pub(super) fn new(trust: Mldsa65TransitionTrust) -> Self {
        Self(Mutex::new(trust))
    }

    fn verify(
        &self,
        answer: &ReceiptResponse,
        submission: B256,
    ) -> Result<ExecutionReceipt, ReceiptResponseError> {
        let schedule = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        answer.verify_with_finality(submission, &*schedule).cloned()
    }

    fn admit(&self, epoch: u64, evidence: &[u8]) -> Result<(), HostError> {
        let failed = |error: &dyn std::fmt::Display| HostError::Trust(error.to_string());
        let mut schedule = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if schedule.latest_epoch() >= epoch {
            return Ok(());
        }
        let committee =
            vera_permission::mldsa65::verify_mldsa65_successor(evidence, &schedule, epoch)
                .map_err(|error| failed(&error))?;
        schedule
            .insert_successor(committee)
            .map_err(|error| failed(&error))
    }

    fn latest_epoch(&self) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .latest_epoch()
    }
}

impl HostedNode {
    /// `answer`'s receipt of `submission`, verified under the home's
    /// committees, following them into the revision's epoch first.
    pub(super) async fn verified_receipt(
        &self,
        rpc: &LocalRpc,
        answer: &ReceiptResponse,
        submission: B256,
    ) -> Result<ExecutionReceipt, HostError> {
        for admitted in 0..=MAX_COMMITTEES {
            match self.finality.verify(answer, submission) {
                Err(ReceiptResponseError::Finality(LightBlockError::UntrustedFinalityEpoch(
                    epoch,
                ))) if self.finality.latest_epoch() < epoch => {
                    if admitted == MAX_COMMITTEES {
                        break;
                    }
                    let next = self.finality.latest_epoch() + 1;
                    let evidence: Option<serde_json::Value> = self
                        .ask(
                            rpc,
                            "vera_getMldsa65CommitteeEvidence",
                            vec![json!(format!("{next:#x}"))],
                        )
                        .await?;
                    let evidence = evidence.ok_or_else(|| {
                        HostError::Trust(format!(
                            "the node has no committee evidence for epoch {next}"
                        ))
                    })?;
                    let bytes = serde_json::to_vec(&evidence)
                        .map_err(|error| HostError::Trust(error.to_string()))?;
                    self.finality.admit(next, &bytes)?;
                }
                verified => {
                    return verified.map_err(|error| HostError::Administration(error.to_string()));
                }
            }
        }
        Err(HostError::Trust(format!(
            "the receipt of {submission:#x} is beyond {MAX_COMMITTEES} committees the host verified"
        )))
    }
}

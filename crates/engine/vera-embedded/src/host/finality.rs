//! The host's own check of a receipt the node returns, under the home's
//! committees.
//!
//! The schedule starts from the committee of epoch 0, which the genesis
//! record determines ([`HostedNode::home_trust`]), and admits each later
//! committee from the node's committee evidence only when its predecessor
//! certified it, as the light client's followed schedule does. It is kept in
//! memory: a host started again rebuilds it from the record.

use alloy_primitives::B256;
use regolith::sync::Atom;
use serde_json::json;
use vera_domain::{
    ExecutionReceipt, LightBlockError, Mldsa65TransitionTrust, ReceiptResponse,
    ReceiptResponseError,
};
use vera_jsonrpc::{LocalRpc, NodeStatus};

use super::{HostError, HostedNode};

/// Most committees one receipt check admits.
const MAX_COMMITTEES: usize = 64;

/// The home's committees the host has verified so far.
#[derive(Debug)]
pub(super) struct HomeFinality(Atom<Mldsa65TransitionTrust>);

impl HomeFinality {
    pub(super) fn new(trust: Mldsa65TransitionTrust) -> Self {
        Self(Atom::new(trust))
    }

    fn verify(
        &self,
        answer: &ReceiptResponse,
        submission: B256,
    ) -> (Result<ExecutionReceipt, ReceiptResponseError>, u64) {
        self.with_schedule(|schedule| {
            (
                answer.verify_with_finality(submission, schedule).cloned(),
                schedule.latest_epoch(),
            )
        })
    }

    fn admit(&self, epoch: u64, evidence: &[u8]) -> Result<(), HostError> {
        let failed = |error: &dyn std::fmt::Display| HostError::Trust(error.to_string());
        loop {
            let current = self.0.load();
            if current.latest_epoch() >= epoch {
                return Ok(());
            }
            let committee =
                vera_permission::mldsa65::verify_mldsa65_successor(evidence, &current, epoch)
                    .map_err(|error| failed(&error))?;
            let mut next = (*current).clone();
            next.insert_successor(committee)
                .map_err(|error| failed(&error))?;
            if self.0.compare_and_swap(&current, next).is_ok() {
                return Ok(());
            }
        }
    }

    /// Read one snapshot of the verified committee schedule.
    pub(super) fn with_schedule<T>(&self, read: impl FnOnce(&Mldsa65TransitionTrust) -> T) -> T {
        read(&self.0.load())
    }

    fn refresh_terms(&self, terms: &vera_domain::HomeTerms) {
        self.0.rcu(|current| {
            let mut schedule = current.clone();
            for change in terms.changes() {
                schedule.hold_term(*change);
            }
            schedule
        });
    }

    fn latest_epoch(&self) -> u64 {
        self.with_schedule(Mldsa65TransitionTrust::latest_epoch)
    }
}

impl HostedNode {
    async fn refresh_terms(&self) -> Result<(), HostError> {
        let held = self.held.read().await;
        let node = held.node.as_ref().ok_or(HostError::NotRunning)?;
        let cached = self
            .finality
            .with_schedule(|schedule| schedule.home_terms().newest().copied());
        if cached == node.accepted_term_change() {
            return Ok(());
        }
        let terms = node.accepted_home_terms().map_err(HostError::refused)?;
        self.finality.refresh_terms(&terms);
        Ok(())
    }

    /// Catch up to the finalized epoch before an administrative request can apply.
    pub(super) async fn refresh_finality(&self, rpc: &LocalRpc) -> Result<(), HostError> {
        let status: NodeStatus = self
            .ask(rpc, "vera_nodeStatus", vec![])
            .await
            .map_err(finality_read_error)?;
        let Some(epoch) = status.finalized_epoch else {
            return Ok(());
        };
        self.refresh_finality_through(rpc, epoch).await
    }

    /// Verify each missing committee through `epoch`. The caller bounds the
    /// entire catch-up with the host start deadline.
    pub(super) async fn refresh_finality_through(
        &self,
        rpc: &LocalRpc,
        epoch: u64,
    ) -> Result<(), HostError> {
        self.refresh_terms().await?;
        loop {
            let latest = self.finality.latest_epoch();
            if latest >= epoch {
                return Ok(());
            }
            self.admit_committee(rpc, latest + 1).await?;
        }
    }

    async fn admit_committee(&self, rpc: &LocalRpc, epoch: u64) -> Result<(), HostError> {
        let evidence: Option<serde_json::Value> = self
            .ask(
                rpc,
                "vera_getMldsa65CommitteeEvidence",
                vec![json!(format!("{epoch:#x}"))],
            )
            .await
            .map_err(finality_read_error)?;
        let evidence = evidence.ok_or_else(|| {
            HostError::Trust(format!(
                "the node has no committee evidence for epoch {epoch}"
            ))
        })?;
        let bytes =
            serde_json::to_vec(&evidence).map_err(|error| HostError::Trust(error.to_string()))?;
        self.finality.admit(epoch, &bytes)
    }

    /// `answer`'s receipt of `submission`, verified under the home's
    /// committees, following them into the revision's epoch first.
    pub(super) async fn verified_receipt(
        &self,
        rpc: &LocalRpc,
        answer: &ReceiptResponse,
        submission: B256,
    ) -> Result<ExecutionReceipt, HostError> {
        self.refresh_terms().await?;
        for admitted in 0..=MAX_COMMITTEES {
            let (verified, latest) = self.finality.verify(answer, submission);
            match verified {
                Err(ReceiptResponseError::Finality(LightBlockError::UntrustedFinalityEpoch(
                    epoch,
                ))) if latest < epoch => {
                    if admitted == MAX_COMMITTEES {
                        break;
                    }
                    self.admit_committee(rpc, latest + 1).await?;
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

fn finality_read_error(error: HostError) -> HostError {
    match error {
        HostError::Administration(message) => HostError::Trust(message),
        error => error,
    }
}

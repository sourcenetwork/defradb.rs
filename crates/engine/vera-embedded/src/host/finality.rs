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
#[derive(Clone, Debug)]
struct Published {
    schedule: Mldsa65TransitionTrust,
    unavailable: Option<String>,
}

#[derive(Debug)]
pub(super) struct HomeFinality(Atom<Published>);

pub(super) trait ReadSchedule<T>:
    for<'schedule> FnOnce(&'schedule Mldsa65TransitionTrust) -> T
{
}

impl<Reader, T> ReadSchedule<T> for Reader where
    Reader: for<'schedule> FnOnce(&'schedule Mldsa65TransitionTrust) -> T
{
}

impl HomeFinality {
    pub(super) fn new(trust: Mldsa65TransitionTrust) -> Self {
        Self(Atom::new(Published {
            schedule: trust,
            unavailable: None,
        }))
    }

    fn verify(
        &self,
        answer: &ReceiptResponse,
        submission: B256,
    ) -> Result<(Result<ExecutionReceipt, ReceiptResponseError>, u64), HostError> {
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
            if let Some(error) = &current.unavailable {
                return Err(HostError::Trust(error.clone()));
            }
            if current.schedule.latest_epoch() >= epoch {
                return Ok(());
            }
            let committee = vera_permission::mldsa65::verify_mldsa65_successor(
                evidence,
                &current.schedule,
                epoch,
            )
            .map_err(|error| failed(&error))?;
            let mut next = (*current).clone();
            next.schedule
                .insert_successor(committee)
                .map_err(|error| failed(&error))?;
            if self.0.compare_and_swap(&current, next).is_ok() {
                return Ok(());
            }
        }
    }

    /// Read one snapshot of the verified committee schedule.
    pub(super) fn with_schedule<T, Reader>(&self, read: Reader) -> Result<T, HostError>
    where
        Reader: ReadSchedule<T>,
    {
        let published = self.0.load();
        if let Some(error) = &published.unavailable {
            return Err(HostError::Trust(error.clone()));
        }
        Ok(read(&published.schedule))
    }

    fn refresh_terms(&self, terms: &vera_domain::HomeTerms) {
        self.0.rcu(|current| {
            let mut published = current.clone();
            for change in terms.changes() {
                published.schedule.hold_term(*change);
            }
            published.unavailable = None;
            published
        });
    }

    pub(super) fn refresh_from(&self, node: &vera_node::EmbeddedNode) -> Result<(), HostError> {
        match node.accepted_home_terms() {
            Ok(terms) => {
                self.refresh_terms(&terms);
                Ok(())
            }
            Err(error) => {
                let message = format!("accepted home terms unavailable: {error}");
                self.0.rcu(|current| Published {
                    unavailable: Some(message.clone()),
                    ..current.clone()
                });
                Err(HostError::Trust(message))
            }
        }
    }

    fn latest_epoch(&self) -> Result<u64, HostError> {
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
        if matches!(&cached, Ok(term) if *term == node.accepted_term_change()) {
            return Ok(());
        }
        if let Err(error) = self.finality.refresh_from(node) {
            self.link.close();
            return Err(error);
        }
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
            let latest = self.finality.latest_epoch()?;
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
            let (verified, latest) = self.finality.verify(answer, submission)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[nuclei::test]
    async fn unreadable_terms_refuse_trust_until_a_verified_refresh() {
        let directory = tempfile::tempdir().unwrap();
        let edge = edge::testing::edge();
        let host = HostedNode::start(crate::host::tests::config(directory.path()), &edge)
            .await
            .unwrap();
        host.finality.0.rcu(|current| Published {
            unavailable: Some("accepted home terms unavailable: fixture read failed".into()),
            ..current.clone()
        });
        assert!(host
            .home_trust()
            .unwrap_err()
            .to_string()
            .contains("accepted home terms unavailable:"));
        host.refresh_terms().await.unwrap();
        assert!(host.home_trust().is_ok());
        host.stop().await.unwrap();
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.acp.vera_home_terms")]
    async fn a_terms_refresh_failure_closes_the_link_and_a_closed_link_stays_closed() {
        let directory = tempfile::tempdir().unwrap();
        let edge = edge::testing::edge();
        let host = HostedNode::start(crate::host::tests::config(directory.path()), &edge)
            .await
            .unwrap();
        assert!(host.link.rpc().is_some(), "a running host is linked");
        host.finality.0.rcu(|current| Published {
            unavailable: Some("accepted home terms unavailable: fixture read failed".into()),
            ..current.clone()
        });
        let holders = directory.path().join("term-holders.json");
        std::fs::write(&holders, b"{").expect("malformed term holders");
        let error = host
            .refresh_terms()
            .await
            .expect_err("a terms read failure refuses trust");
        assert!(
            error
                .to_string()
                .contains("accepted home terms unavailable:"),
            "{error}"
        );
        assert!(
            host.link.rpc().is_none(),
            "a terms read failure closes the link"
        );

        std::fs::remove_file(&holders).expect("healthy term holders");
        host.refresh_terms().await.unwrap();
        assert!(host.home_trust().is_ok(), "the readable terms are trusted");
        assert!(
            host.link.rpc().is_none(),
            "a closed link stays closed after the terms recover"
        );
        host.stop().await.unwrap();
    }
}
